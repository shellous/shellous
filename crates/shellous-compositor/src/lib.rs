//! Compositor services for shells: workspaces, outputs and the focused
//! window as signals, plus requests like switching workspace.
//!
//! [`Compositor`] holds the state and is the same for every compositor. A
//! backend fills it through a [`Store`] and carries out requests through the
//! [`Backend`] trait. [`CompositorService`] picks the backend for the running
//! compositor; Hyprland is built in.
//!
//! The backend's event source runs in the shell's calloop loop: it wakes only
//! when the compositor sends an event, and sets only the signals whose value
//! changed. No polling, no threads.
//!
//! ```no_run
//! # use calloop::EventLoop;
//! use shellous_compositor::CompositorService;
//! use shellous_service::Service;
//!
//! # let event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
//! let compositor = CompositorService::default().start(&event_loop.handle())?;
//! let active = compositor.active_workspace();
//! # Ok::<(), shellous_compositor::CompositorError>(())
//! ```

mod state;

#[cfg(feature = "hyprland")]
pub mod hyprland;

use calloop::{EventSource, LoopHandle, Poll, PostAction, Readiness, Token, TokenFactory};
use shellous_service::Service;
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

    #[error("event loop: {0}")]
    Loop(calloop::Error),
}

impl<S> From<calloop::InsertError<S>> for CompositorError {
    fn from(e: calloop::InsertError<S>) -> Self {
        Self::Loop(e.error)
    }
}

const BACKENDS: &[&str] = &[
    #[cfg(feature = "hyprland")]
    "hyprland",
];

/// The compositor service: connects to the running compositor with the
/// matching built-in backend and keeps a [`Compositor`] live from its event
/// stream.
///
/// The first state is fetched synchronously by [`Service::start`]; after
/// that the event socket wakes the loop only when the compositor reports a
/// change.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompositorService;

impl Service for CompositorService {
    type Handle = Compositor;
    type Error = CompositorError;

    const NAME: &'static str = "compositor";

    fn start<D: 'static>(
        self,
        handle: &LoopHandle<'static, D>,
    ) -> Result<Compositor, CompositorError> {
        let (compositor, source) = connect()?;
        // The source batches its own signal writes.
        handle.insert_source(source, |(), (), _| {})?;
        tracing::info!(backend = compositor.backend_name(), "compositor service started");
        Ok(compositor)
    }
}

/// The running compositor's backend: its state and its event source.
fn connect() -> Result<(Compositor, CompositorSource), CompositorError> {
    #[cfg(feature = "hyprland")]
    if hyprland::detected() {
        let (compositor, source) = hyprland::connect()?;
        return Ok((compositor, CompositorSource(Inner::Hyprland(source))));
    }
    Err(CompositorError::Unsupported)
}

/// The event source of whichever backend [`connect`] chose.
struct CompositorSource(Inner);

enum Inner {
    #[cfg(feature = "hyprland")]
    Hyprland(hyprland::HyprlandSource),
}

macro_rules! each_backend {
    ($self:expr, $source:ident => $body:expr) => {
        // By place, not &mut: with no backend built in, `Inner` is empty and
        // the match has no arms.
        match $self.0 {
            #[cfg(feature = "hyprland")]
            Inner::Hyprland(ref mut $source) => $body,
        }
    };
}

// With no backend built in, the methods never run and ignore their arguments.
#[cfg_attr(not(feature = "hyprland"), allow(unused_variables))]
impl EventSource for CompositorSource {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = std::io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        callback: F,
    ) -> std::io::Result<PostAction>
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
