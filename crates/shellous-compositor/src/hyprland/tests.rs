use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use calloop::EventLoop;
use shellous_reactive::{effect, graph_stats, signal};

use super::event::{Event, parse};
use super::*;

#[test]
fn parses_events() {
    assert_eq!(parse("workspacev2>>3,3"), Event::Workspace(3));
    assert_eq!(
        parse("focusedmonv2>>DP-1,7"),
        Event::FocusedMonitor { name: "DP-1", workspace: Some(7) }
    );
    assert_eq!(
        parse("activewindow>>kitty,a, b"),
        Event::ActiveWindow { class: "kitty", title: "a, b" }
    );
    assert_eq!(parse("activewindow>>,"), Event::ActiveWindow { class: "", title: "" });
    assert_eq!(
        parse("activewindowv2>>5a2d79744700"),
        Event::ActiveWindowAddress(Some(0x5a2d_7974_4700))
    );
    assert_eq!(parse("activewindowv2>>"), Event::ActiveWindowAddress(None));
    assert_eq!(
        parse("windowtitlev2>>ab,x>>y"),
        Event::WindowTitle { address: 0xab, title: "x>>y" }
    );
    assert_eq!(parse("openwindow>>ab,1,kitty,t"), Event::Workspaces);
    assert_eq!(parse("monitoraddedv2>>1,DP-2,desc"), Event::Monitors);
    assert_eq!(parse("submap>>"), Event::Ignored);
    assert_eq!(parse("garbage"), Event::Ignored);
    assert_eq!(parse("workspacev2>>x,y"), Event::Ignored);
}

/// A fake Hyprland: canned JSON replies on `.socket.sock`, and an event
/// stream on `.socket2.sock` that the test writes to.
struct Fake {
    dir: PathBuf,
    workspaces: Arc<Mutex<String>>,
    requests: Arc<Mutex<Vec<String>>>,
    events: UnixStream,
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

const MONITORS: &str = r#"[{"name":"A","focused":true,"activeWorkspace":{"id":1}},{"name":"B","focused":false,"activeWorkspace":{"id":2}}]"#;

/// Starts the fake and connects to it. Returns the fake, the state and a
/// loop with the source inserted.
fn start() -> (Fake, Compositor, EventLoop<'static, ()>) {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shellous-hypr-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let workspaces = Arc::new(Mutex::new(
        r#"[{"id":2,"name":"2","monitor":"B","windows":1,"hasfullscreen":false},
            {"id":1,"name":"1","monitor":"A","windows":3,"hasfullscreen":true},
            {"id":-98,"name":"special:s","monitor":"A","windows":1,"hasfullscreen":false}]"#
            .to_owned(),
    ));
    let requests = Arc::new(Mutex::new(Vec::new()));

    let requests_listener = UnixListener::bind(dir.join(".socket.sock")).unwrap();
    let (ws, reqs) = (Arc::clone(&workspaces), Arc::clone(&requests));
    std::thread::spawn(move || {
        for stream in requests_listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = [0u8; 256];
            let n = stream.read(&mut buf).unwrap();
            let command = String::from_utf8_lossy(&buf[..n]).into_owned();
            let reply = match command.as_str() {
                "j/workspaces" => ws.lock().unwrap().clone(),
                "j/monitors" => MONITORS.to_owned(),
                "j/activewindow" => {
                    r#"{"address":"0xab","class":"kitty","title":"shell"}"#.to_owned()
                }
                c if c.starts_with("dispatch hl.dsp.") => "ok".to_owned(),
                _ => "unknown request".to_owned(),
            };
            reqs.lock().unwrap().push(command);
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });

    let events_listener = UnixListener::bind(dir.join(".socket2.sock")).unwrap();
    let accept = std::thread::spawn(move || events_listener.accept().unwrap().0);

    let (compositor, source) = connect_at(dir.clone()).unwrap();
    let events = accept.join().unwrap();
    let event_loop = EventLoop::try_new().unwrap();
    event_loop.handle().insert_source(source, |(), (), _| {}).unwrap();
    requests.lock().unwrap().clear();
    (Fake { dir, workspaces, requests, events }, compositor, event_loop)
}

impl Fake {
    fn send(&mut self, lines: &str, event_loop: &mut EventLoop<'static, ()>) {
        self.events.write_all(lines.as_bytes()).unwrap();
        event_loop.dispatch(Some(Duration::from_millis(500)), &mut ()).unwrap();
    }

    fn requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn snapshot_on_connect() {
    let (_fake, wm, _loop) = start();
    let ids: Vec<_> = wm.workspaces().get_untracked().iter().map(|w| w.id).collect();
    assert_eq!(ids, [1, 2], "sorted, special dropped");
    let one = &wm.workspaces().get_untracked()[0];
    assert_eq!((one.monitor.as_deref(), one.windows, one.fullscreen), (Some("A"), 3, true));
    assert_eq!(wm.active_workspace().get_untracked(), Some(1));
    assert_eq!(wm.active_workspace_on("B").get_untracked(), Some(2));
    let window = wm.active_window().get_untracked().unwrap();
    assert_eq!(
        (window.address, window.class.as_str(), window.title.as_str()),
        (0xab, "kitty", "shell")
    );
}

#[test]
fn frequent_events_update_without_requests() {
    let (mut fake, wm, mut event_loop) = start();
    let active = wm.active_workspace();
    let on_b = wm.active_workspace_on("B");

    fake.send("workspacev2>>4,4\n", &mut event_loop);
    assert_eq!(active.get_untracked(), Some(4));
    assert_eq!(on_b.get_untracked(), Some(2), "only the focused output switched");

    fake.send("focusedmonv2>>B,2\n", &mut event_loop);
    assert_eq!(active.get_untracked(), Some(2));

    fake.send("windowtitlev2>>ab,vim\n", &mut event_loop);
    assert_eq!(wm.active_window().get_untracked().unwrap().title, "vim");
    fake.send("activewindow>>,\nactivewindowv2>>\n", &mut event_loop);
    assert_eq!(wm.active_window().get_untracked(), None);

    assert!(fake.requests().is_empty(), "no IPC round trips for these");
}

#[test]
fn partial_lines_wait_for_the_rest() {
    let (mut fake, wm, mut event_loop) = start();
    let active = wm.active_workspace();
    fake.send("workspacev2>>", &mut event_loop);
    assert_eq!(active.get_untracked(), Some(1));
    fake.send("5,5\n", &mut event_loop);
    assert_eq!(active.get_untracked(), Some(5));
}

#[test]
fn structural_events_refetch_once_per_batch() {
    let (mut fake, wm, mut event_loop) = start();
    *fake.workspaces.lock().unwrap() =
        r#"[{"id":1,"name":"1","monitor":"A","windows":4}]"#.to_owned();
    fake.send(
        "openwindow>>cd,1,kitty,t\ncreateworkspacev2>>3,3\ndestroyworkspacev2>>2,2\n",
        &mut event_loop,
    );
    assert_eq!(fake.requests(), ["j/workspaces"]);
    let ws = wm.workspaces().get_untracked();
    assert_eq!((ws.len(), ws[0].windows), (1, 4));
}

#[test]
fn unchanged_state_notifies_nothing() {
    let (mut fake, wm, mut event_loop) = start();
    let runs = signal(0u32);
    let workspaces = wm.workspaces();
    let active = wm.active_workspace();
    effect(move || {
        workspaces.with(|_| ());
        active.get();
        runs.update(|r| *r += 1);
    });
    let base = runs.get_untracked();

    // Same workspace again, a refetch with identical JSON, the focused
    // output re-reporting itself, and a title change of an unfocused window.
    fake.send(
        "workspacev2>>1,1\nrenameworkspace>>1,1\nfocusedmonv2>>A,1\nwindowtitlev2>>ff,x\n",
        &mut event_loop,
    );
    assert_eq!(runs.get_untracked(), base);

    fake.send("workspacev2>>2,2\n", &mut event_loop);
    assert_eq!(runs.get_untracked(), base + 1);
}

#[test]
fn focus_workspace_dispatches_lua() {
    let (fake, wm, _loop) = start();
    wm.focus_workspace(3);
    wm.focus_workspace(4);
    assert_eq!(
        fake.requests(),
        ["dispatch hl.dsp.focus({workspace = 3})", "dispatch hl.dsp.focus({workspace = 4})"]
    );
}

#[test]
fn state_signals_survive_the_scope_that_connected() {
    let before = graph_stats().signals;
    let (_fake, wm, _loop) = start();
    let (_, owner) = shellous_reactive::create_root(|| wm.active_workspace());
    owner.dispose();
    assert!(wm.workspaces().is_alive());
    assert!(graph_stats().signals >= before + 4);
}
