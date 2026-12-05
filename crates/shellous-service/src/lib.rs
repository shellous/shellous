//! The shape every shellous service has: something that watches a part of
//! the system (the compositor, the battery, audio, the network) and shows
//! it to the shell as signals.
//!
//! A service is a value describing what to watch. [`Service::start`] reads
//! the current state synchronously, so the first frame already shows real
//! values, and adds the service's event sources (sockets, timers) to the
//! shell's calloop loop. What it returns is a handle of signals and
//! requests, cheap to copy into views.
//!
//! The rules a service follows, so that a shell with many of them stays
//! cheap:
//! - **No threads.** Sources are file descriptors or timers in the loop.
//! - **No polling where the system notifies.** Wake on events; a timer only
//!   for what the system does not report.
//! - **Write a signal only when its value changed**, and batch the writes of
//!   one wakeup (`shellous_reactive::batch`), so views update once.
//!
//! With the `shellous` crate, start a service with `App::service`, which
//! starts each service type once and returns the same handle afterwards.
//! Without it, call [`Service::start`] with your own loop's handle.

use calloop::LoopHandle;

/// A system service shown as signals. See the [crate docs](crate).
pub trait Service: 'static {
    /// What the shell keeps: signals and request methods. Usually `Copy`.
    type Handle: Clone + 'static;
    /// Why the service could not start.
    type Error: std::error::Error + 'static;

    /// Short name, for logs and errors.
    const NAME: &'static str;

    /// Reads the initial state and inserts the service's event sources into
    /// `handle`'s loop. The handle's signals stay live while the loop runs.
    ///
    /// Source callbacks must not need the loop's data `D`: services are
    /// independent of the shell's state.
    fn start<D: 'static>(
        self,
        handle: &LoopHandle<'static, D>,
    ) -> Result<Self::Handle, Self::Error>;
}
