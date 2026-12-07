//! Against the real compositor, with `wl-copy` and `wl-paste` (wl-clipboard)
//! as the other clients. Changes the clipboard (and puts it back). Run with
//! `cargo test -p shellous-clipboard --test live -- --ignored`.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use calloop::EventLoop;
use shellous_clipboard::{Clipboard, ClipboardService};
use shellous_service::Service;

fn run_until(event_loop: &mut EventLoop<'static, ()>, until: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !until() && Instant::now() < deadline {
        event_loop.dispatch(Some(Duration::from_millis(10)), &mut ()).unwrap();
    }
}

fn copy(text: &str) {
    let status = Command::new("wl-copy").arg(text).status().expect("wl-copy (wl-clipboard)");
    assert!(status.success());
}

fn top(clipboard: Clipboard) -> Option<String> {
    clipboard.history().with(|h| h.first().and_then(|e| e.text()).map(str::to_owned))
}

#[test]
#[ignore = "needs a Wayland session and wl-clipboard; changes the clipboard"]
fn records_copies_and_serves_an_entry_copied_back() {
    let saved = Command::new("wl-paste").arg("-n").output().ok().map(|o| o.stdout);
    let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().unwrap();
    let clipboard = ClipboardService::default().start(&event_loop.handle()).unwrap();

    copy("shellous live first");
    run_until(&mut event_loop, || top(clipboard).as_deref() == Some("shellous live first"));
    copy("shellous live second");
    run_until(&mut event_loop, || top(clipboard).as_deref() == Some("shellous live second"));
    assert_eq!(top(clipboard).as_deref(), Some("shellous live second"));

    // Copy the first one back, and paste it from another client while the
    // loop serves it.
    let first = clipboard
        .history()
        .with(|h| h.iter().find(|e| e.text() == Some("shellous live first")).map(|e| e.id()))
        .expect("recorded");
    clipboard.copy(first);
    let len = clipboard.history().with(Vec::len);
    let paste = Command::new("wl-paste").arg("-n").stdout(Stdio::piped()).spawn().unwrap();
    let pasted = std::thread::spawn(move || paste.wait_with_output().unwrap().stdout);
    run_until(&mut event_loop, || pasted.is_finished());
    assert_eq!(String::from_utf8(pasted.join().unwrap()).unwrap(), "shellous live first");
    assert_eq!(top(clipboard).as_deref(), Some("shellous live first"), "moved to the top");

    // Our own copy coming back from the compositor is not recorded again.
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        event_loop.dispatch(Some(Duration::from_millis(10)), &mut ()).unwrap();
    }
    assert_eq!(clipboard.history().with(Vec::len), len);

    if let Some(saved) = saved.filter(|s| !s.is_empty()) {
        let mut restore = Command::new("wl-copy").stdin(Stdio::piped()).spawn().unwrap();
        use std::io::Write;
        restore.stdin.take().unwrap().write_all(&saved).unwrap();
        restore.wait().unwrap();
    }
}
