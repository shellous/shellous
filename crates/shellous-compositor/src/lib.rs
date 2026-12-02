//! Compositor services for shells: workspaces, outputs and the focused
//! window as signals, plus requests like switching workspace.
//!
//! [`Compositor`] holds the state and is the same for every compositor. A
//! backend fills it through a [`Store`] and carries out requests through the
//! [`Backend`] trait. [`connect`] picks the backend for the running
//! compositor; Hyprland is built in.
//!
//! The backend's event source runs in the shell's calloop loop: it wakes only
//! when the compositor sends an event, and sets only the signals whose value
//! changed. No polling, no threads.
//!
//! ```no_run
//! # use calloop::EventLoop;
//! let (compositor, source) = shellous_compositor::connect()?;
//! # let event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
//! event_loop.handle().insert_source(source, |(), (), _| {}).unwrap();
//! let active = compositor.active_workspace();
//! # Ok::<(), shellous_compositor::CompositorError>(())
//! ```

mod state;

#[cfg(feature = "hyprland")]
pub mod hyprland;

use calloop::{EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use thiserror::Error;

pub use state::{Backend, Compositor, Monitor, Store, Window, Workspace, WorkspaceId};

/// Errors from talking to the compositor.
#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("no supported compositor found (built-in backends: {})", BACKENDS.join(", "))]
    Unsupported,

    #[error("the compositor's instance variable is set but it is not reachable")]
    NotRunning,

    #[error("compositor IPC: {0}")]
    Io(#[from] std::io::Error),

    #[error("unexpected compositor reply: {0}")]
    Protocol(String),

    #[error("compositor refused the request: {0}")]
    Dispatch(String),
}

const BACKENDS: &[&str] = &[
    #[cfg(feature = "hyprland")]
    "hyprland",
];

/// Connects to the running compositor with the matching built-in backend.
/// Insert the source into the event loop to keep the state live; without it
/// the state is a snapshot.
pub fn connect() -> Result<(Compositor, CompositorSource), CompositorError> {
    #[cfg(feature = "hyprland")]
    if hyprland::detected() {
        let (compositor, source) = hyprland::connect()?;
        return Ok((compositor, CompositorSource(Inner::Hyprland(source))));
    }
    Err(CompositorError::Unsupported)
}

/// The event source of whichever backend [`connect`] chose.
pub struct CompositorSource(Inner);

enum Inner {
    #[cfg(feature = "hyprland")]
    Hyprland(hyprland::HyprlandSource),
}

macro_rules! each_backend {
    ($self:expr, $source:ident => $body:expr) => {
        match &mut $self.0 {
            #[cfg(feature = "hyprland")]
            Inner::Hyprland($source) => $body,
        }
    };
}

impl EventSource for CompositorSource {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = std::io::Error;

    fn process_events<F>(&mut self, readiness: Readiness, token: Token, callback: F) -> std::io::Result<PostAction>
    where
        F: FnMut((), &mut ()),
    {
        each_backend!(self, s => s.process_events(readiness, token, callback))
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        each_backend!(self, s => s.register(poll, factory))
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        each_backend!(self, s => s.reregister(poll, factory))
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        each_backend!(self, s => s.unregister(poll))
    }
}

