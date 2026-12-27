//! Timers that belong to a view: [`timeout`] runs a closure once after a
//! delay, [`interval`] runs one every period.
//!
//! ```no_run
//! use std::time::Duration;
//! use shellous::prelude::*;
//!
//! fn osd(level: ReadSignal<u8>) -> impl View {
//!     let shown = signal(true);
//!     // Hides after 2 s. If the OSD is disposed first, this never runs.
//!     timeout(Duration::from_secs(2), move || shown.set(false));
//!     show(shown, move || text(move || format!("{}%", level.get())))
//! }
//! ```
//!
//! Like a [task](crate::task), a timer belongs to the reactive scope that
//! created it (a view, an effect run): when that scope is disposed or
//! reruns, the timer is cancelled. Its callback runs in that scope too, so
//! what it creates is cleaned up with it, and signal writes in it are
//! batched (views update once per call).
//!
//! Timers can be created at any time on the loop thread, before or while
//! the app runs. While none is due, they cost nothing: the loop sleeps
//! until the next deadline.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use shellous_reactive::{Owner, batch, on_cleanup};

/// Runs `f` once, `delay` from now, on the loop thread.
///
/// Cancelled when the current reactive scope is disposed or reruns, or by
/// [`Timeout::cancel`]. Signal writes in `f` are batched.
///
/// # Panics
///
/// If this thread has no shellous event loop: create the
/// [`App`](crate::App) first (or call [`install`] for your own loop).
pub fn timeout(delay: Duration, f: impl FnOnce() + 'static) -> Timeout {
    let mut f = Some(f);
    schedule(Instant::now() + delay, move || {
        if let Some(f) = f.take() {
            f();
        }
        None
    })
}

/// Runs `f` every `period`, starting one `period` from now, until
/// cancelled.
///
/// Ticks follow a fixed schedule (start + n × period), so they do not drift
/// however long `f` takes. If the loop was held up past one or more ticks,
/// those are skipped, not run in a burst: `f` runs once, and the next tick
/// is the next one on the schedule.
///
/// Cancelled like [`timeout`]. For a delay that changes from tick to tick,
/// such as a clock waking on each second, call [`timeout`] again from its
/// callback.
///
/// # Panics
///
/// If `period` is zero (the loop would never sleep), or like [`timeout`].
pub fn interval(period: Duration, mut f: impl FnMut() + 'static) -> Timeout {
    assert!(!period.is_zero(), "an interval's period must be more than zero");
    let mut at = Instant::now() + period;
    schedule(at, move || {
        f();
        at = next_tick(at, period, Instant::now());
        Some(at)
    })
}

/// The first tick of the schedule `last + n × period` after `now`.
///
/// Computed, not stepped through tick by tick: after a long stall (a
/// suspend, say) a short period would otherwise loop millions of times.
fn next_tick(last: Instant, period: Duration, now: Instant) -> Instant {
    let next = last + period;
    if next > now {
        return next;
    }
    // How far `now` is into its period, then the rest of that period.
    let into = (now - next).as_nanos() % period.as_nanos();
    now + period - Duration::from_nanos(into as u64)
}

/// A running [`timeout`] or [`interval`]. Dropping it does not cancel the
/// timer: its scope does, or [`cancel`](Self::cancel). Use it on the loop
/// thread that created it.
#[derive(Clone)]
pub struct Timeout(Rc<Inner>);

/// What the handle and the loop's callback share.
struct Inner {
    /// The loop the timer was added to, to remove it from that one.
    event_loop: Weak<Loop>,
    /// The timer's registration, while it is in the loop.
    token: Cell<Option<RegistrationToken>>,
    /// Cancelled, or finished: it will not run again.
    done: Cell<bool>,
    /// Its callback is running right now.
    firing: Cell<bool>,
}

impl fmt::Debug for Timeout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Timeout").field("pending", &self.is_pending()).finish()
    }
}

impl Timeout {
    /// Stops the timer: its callback never runs again, and is dropped (with
    /// what it captured) right here, or as soon as the call to it now
    /// running returns. Does nothing if it already finished.
    pub fn cancel(&self) {
        let inner = &self.0;
        if inner.done.replace(true) {
            return;
        }
        // calloop cannot remove a source from inside that source's own
        // callback. The callback sees `done` when it returns and drops the
        // timer itself.
        if inner.firing.get() {
            return;
        }
        if let (Some(token), Some(event_loop)) = (inner.token.take(), inner.event_loop.upgrade()) {
            (event_loop.remove)(token);
        }
    }

    /// False once a timeout has run, or the timer was cancelled.
    pub fn is_pending(&self) -> bool {
        !self.0.done.get()
    }
}

/// Adds a timer first due at `first`. Each time it is due, `f` runs and
/// says when it is next due, or `None` to stop.
fn schedule(first: Instant, mut f: impl FnMut() -> Option<Instant> + 'static) -> Timeout {
    let event_loop = current_loop();
    let owner = Owner::current();
    let inner = Rc::new(Inner {
        event_loop: Rc::downgrade(&event_loop),
        token: Cell::new(None),
        done: Cell::new(false),
        firing: Cell::new(false),
    });

    let state = Rc::clone(&inner);
    let callback = Box::new(move || {
        if state.done.get() {
            return TimeoutAction::Drop;
        }
        let next = {
            let _firing = Firing::start(&state.firing);
            batch(|| match owner {
                Some(owner) => owner.run_in(&mut f),
                None => f(),
            })
        };
        match next {
            // `f` may have cancelled its own timer.
            Some(at) if !state.done.get() => TimeoutAction::ToInstant(at),
            _ => {
                state.done.set(true);
                state.token.set(None);
                TimeoutAction::Drop
            }
        }
    });

    match (event_loop.insert)(first, callback) {
        Some(token) => inner.token.set(Some(token)),
        None => inner.done.set(true),
    }
    let timer = Timeout(inner);
    let handle = timer.clone();
    // Without a scope (in `main`, say) the timer runs until cancelled.
    on_cleanup(move || handle.cancel());
    timer
}

/// Sets a flag while alive, and clears it on drop, even if the callback
/// panics.
struct Firing<'a>(&'a Cell<bool>);

impl<'a> Firing<'a> {
    fn start(flag: &'a Cell<bool>) -> Self {
        flag.set(true);
        Self(flag)
    }
}

impl Drop for Firing<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

type Callback = Box<dyn FnMut() -> TimeoutAction>;

/// The thread's event loop, as two closures. The loop's handle is
/// `LoopHandle<State<D>>`, generic over the app's data; timers never touch
/// that data, so closures that hide `D` are all a thread-local needs.
struct Loop {
    insert: Box<dyn Fn(Instant, Callback) -> Option<RegistrationToken>>,
    remove: Box<dyn Fn(RegistrationToken)>,
}

thread_local! {
    static LOOP: RefCell<Option<Rc<Loop>>> = const { RefCell::new(None) };
}

/// Lets this thread create timers, on `handle`'s loop.
/// [`App`](crate::App) does this for you; call it only for a calloop loop
/// of your own. Timers already added to an earlier loop stay in that one.
pub fn install<D: 'static>(handle: &LoopHandle<'static, D>) {
    let (insert, remove) = (handle.clone(), handle.clone());
    let event_loop = Loop {
        insert: Box::new(move |at, mut callback: Callback| {
            insert
                .insert_source(Timer::from_deadline(at), move |_, _, _| callback())
                .inspect_err(|e| tracing::warn!(error = %e.error, "cannot add a timer"))
                .ok()
        }),
        remove: Box::new(move |token| remove.remove(token)),
    };
    LOOP.set(Some(Rc::new(event_loop)));
}

fn current_loop() -> Rc<Loop> {
    LOOP.with_borrow(Clone::clone).expect(
        "timers need a shellous event loop on this thread: create the App first \
         (timers created before App::new have no loop to run on)",
    )
}

#[cfg(test)]
mod tests;
