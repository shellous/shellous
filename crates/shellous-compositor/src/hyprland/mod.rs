//! Hyprland backend.
//!
//! - **Startup:** one JSON snapshot each of workspaces, monitors and the
//!   focused window over the request socket.
//! - **Then:** the socket2 event stream, read in the calloop loop when it is
//!   readable. Frequent events (workspace switch, focus, title) update state
//!   directly from the line; structural ones (workspace created, window
//!   opened, output added) refetch the affected list once per batch of
//!   lines.
//! - **Dispatch:** Lua syntax on 0.57+, the old syntax before, detected on
//!   first use.

mod event;
mod ipc;

use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;

use calloop::generic::Generic;
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
use shellous_reactive::batch;

use self::event::Event;
use self::ipc::Ipc;
use crate::{Backend, Compositor, CompositorError, Store, WorkspaceId};

/// Read size for socket2; the buffer grows past it only for long lines.
const CHUNK: usize = 4096;

/// Whether this process runs under Hyprland.
pub fn detected() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

/// Connects to the running Hyprland: snapshots its state and opens the event
/// stream. Insert the returned source into the event loop to keep the state
/// live.
pub fn connect() -> Result<(Compositor, HyprlandSource), CompositorError> {
    let signature =
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").ok_or(CompositorError::NotRunning)?;
    // 0.40+ keeps sockets under the runtime dir; older ones under /tmp.
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| PathBuf::from(d).join("hypr").join(&signature))
        .filter(|d| d.join(".socket2.sock").exists())
        .unwrap_or_else(|| PathBuf::from("/tmp/hypr").join(&signature));
    connect_at(dir)
}

/// Connects to the Hyprland whose sockets are in `dir`.
pub(crate) fn connect_at(dir: PathBuf) -> Result<(Compositor, HyprlandSource), CompositorError> {
    let ipc = Rc::new(Ipc::new(dir));
    let events = UnixStream::connect(ipc.dir.join(".socket2.sock"))?;
    events.set_nonblocking(true)?;

    let (compositor, store) = Compositor::new(HyprlandBackend(Rc::clone(&ipc)));
    batch(|| -> Result<(), CompositorError> {
        store.set_workspaces(ipc.workspaces()?);
        store.set_monitors(ipc.monitors()?);
        store.set_active_window(ipc.active_window()?);
        Ok(())
    })?;
    tracing::info!(dir = %ipc.dir.display(), "connected to hyprland");

    let source = HyprlandSource {
        socket: Generic::new(events, Interest::READ, Mode::Level),
        buf: Vec::with_capacity(CHUNK),
        ipc,
        store,
    };
    Ok((compositor, source))
}

struct HyprlandBackend(Rc<Ipc>);

impl Backend for HyprlandBackend {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn focus_workspace(&self, id: WorkspaceId) -> Result<(), CompositorError> {
        self.0.focus_workspace(id)
    }
}

/// The socket2 event stream as a calloop source. It updates the
/// [`Compositor`] signals itself (batched); its callback runs after each
/// batch of events.
pub struct HyprlandSource {
    socket: Generic<UnixStream>,
    /// Bytes read but not yet a complete line.
    buf: Vec<u8>,
    ipc: Rc<Ipc>,
    store: Store,
}

#[derive(Default)]
struct Refetch {
    workspaces: bool,
    monitors: bool,
}

impl HyprlandSource {
    /// Applies every complete line in `buf`, then refetches what structural
    /// events invalidated. Leaves a partial last line in place.
    fn apply(buf: &mut Vec<u8>, ipc: &Ipc, store: Store) {
        let Some(end) = buf.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        let mut refetch = Refetch::default();
        batch(|| {
            for line in buf[..end].split(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(line);
                tracing::trace!(%line, "hyprland event");
                match event::parse(&line) {
                    Event::Workspace(id) => store.set_active_workspace(id),
                    Event::FocusedMonitor { name, workspace } => {
                        store.set_focused_monitor(name, workspace)
                    }
                    Event::ActiveWindow { class: "", title: "" } => store.set_active_window(None),
                    Event::ActiveWindow { class, title } => {
                        store.set_active_window_info(class, title)
                    }
                    Event::ActiveWindowAddress(address) => store.set_active_window_address(address),
                    Event::WindowTitle { address, title } => store.set_window_title(address, title),
                    Event::Workspaces => refetch.workspaces = true,
                    Event::Monitors => refetch = Refetch { workspaces: true, monitors: true },
                    Event::Ignored => {}
                }
            }
            if refetch.workspaces {
                match ipc.workspaces() {
                    Ok(w) => store.set_workspaces(w),
                    Err(error) => tracing::warn!(%error, "refetching hyprland workspaces"),
                }
            }
            if refetch.monitors {
                match ipc.monitors() {
                    Ok(m) => store.set_monitors(m),
                    Err(error) => tracing::warn!(%error, "refetching hyprland monitors"),
                }
            }
        });
        buf.drain(..=end);
    }
}

impl EventSource for HyprlandSource {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut((), &mut ()),
    {
        let Self { socket, buf, ipc, store } = self;
        let action = socket.process_events(readiness, token, |_, stream| {
            let mut closed = false;
            loop {
                let len = buf.len();
                buf.resize(len + CHUNK, 0);
                let read = (&**stream).read(&mut buf[len..]);
                buf.truncate(len + *read.as_ref().unwrap_or(&0));
                match read {
                    Ok(0) => {
                        closed = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            Self::apply(buf, ipc, *store);
            if closed {
                tracing::warn!("hyprland closed its event socket; compositor state is now frozen");
                return Ok(PostAction::Remove);
            }
            Ok(PostAction::Continue)
        })?;
        callback((), &mut ());
        Ok(action)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.socket.register(poll, factory)
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.socket.reregister(poll, factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.socket.unregister(poll)
    }
}

#[cfg(test)]
mod tests;
