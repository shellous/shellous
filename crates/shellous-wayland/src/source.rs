use std::cell::Cell;
use std::io::ErrorKind;
use std::rc::Rc;

use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
use wayland_client::Connection;
use wayland_client::backend::WaylandError as BackendError;

use crate::error::WaylandError;

/// `calloop` event source for the Wayland socket.
///
/// It fires when the socket is readable, when events are already queued in
/// libwayland (for example after EGL read the socket during
/// `eglSwapBuffers`), or when [`WaylandEvent`](crate::WaylandEvent)s are
/// waiting for [`Wayland::next_event`](crate::Wayland::next_event). The
/// callback should call [`Wayland::read_and_dispatch`](crate::Wayland::read_and_dispatch)
/// and then drain events with `next_event`.
///
/// Before the loop sleeps, the source flushes outgoing requests, so requests
/// made anywhere in the loop iteration reach the compositor.
pub struct WaylandSource {
    connection: Connection,
    has_events: Rc<Cell<bool>>,
    token: Option<Token>,
}

impl WaylandSource {
    pub(crate) fn new(connection: Connection, has_events: Rc<Cell<bool>>) -> Self {
        Self { connection, has_events, token: None }
    }
}

const READABLE: Readiness = Readiness { readable: true, writable: false, error: false };

fn would_block(e: &BackendError) -> bool {
    matches!(e, BackendError::Io(io) if io.kind() == ErrorKind::WouldBlock)
}

impl EventSource for WaylandSource {
    type Event = ();
    type Metadata = ();
    type Ret = Result<(), WaylandError>;
    type Error = WaylandError;

    const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

    fn process_events<F>(
        &mut self,
        _readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        if self.token == Some(token) {
            callback((), &mut ())?;
        }
        Ok(PostAction::Continue)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        let token = factory.token();
        self.token = Some(token);
        // SAFETY: the fd belongs to `self.connection`, which this source owns,
        // so it stays open until calloop unregisters the source.
        unsafe { poll.register(&self.connection, Interest::READ, Mode::Level, token) }
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        let token = factory.token();
        self.token = Some(token);
        poll.reregister(&self.connection, Interest::READ, Mode::Level, token)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.token = None;
        poll.unregister(&self.connection)
    }

    fn before_sleep(&mut self) -> calloop::Result<Option<(Readiness, Token)>> {
        // A full send buffer (WouldBlock) is retried on the next iteration.
        if let Err(e) = self.connection.flush() {
            if !would_block(&e) {
                tracing::error!(error = %e, "flushing Wayland requests failed");
                return Err(calloop::Error::OtherError(Box::new(e)));
            }
            tracing::debug!("Wayland send buffer full, retrying flush next iteration");
        }

        // Events dispatched outside the callback (e.g. during `connect`)
        // wait in our queue; the fd will not wake us for them.
        if self.has_events.get() {
            tracing::trace!("shellous events queued, waking loop");
            return Ok(self.token.map(|t| (READABLE, t)));
        }

        // `prepare_read` fails when events are already queued in libwayland.
        // The fd will not wake us for those either.
        match self.connection.prepare_read() {
            Some(_guard) => Ok(None), // dropping the guard cancels the read
            None => {
                tracing::trace!("events already queued, waking loop");
                Ok(self.token.map(|t| (READABLE, t)))
            }
        }
    }
}
