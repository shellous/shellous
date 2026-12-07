//! Moving clipboard data through pipes without ever blocking the loop.
//!
//! The other client may be slow, hung or hostile: every transfer reads or
//! writes only when its pipe is ready, stops at a size limit, and gives up
//! after a timeout.

use std::cell::Cell;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::io::Errno;

/// How long a transfer may take, in total.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Read and write in pieces of this size.
const CHUNK: usize = 64 * 1024;

/// Called with the data read, or `None` if it was too big, failed or timed
/// out.
pub(crate) type Done = Box<dyn FnOnce(Option<Vec<u8>>)>;

pub(crate) enum Transfer {
    /// Read `fd` to its end, up to `limit` bytes, then call `done`.
    Read { fd: OwnedFd, limit: usize, done: Done },
    /// Write all of `bytes` to `fd`, then close it.
    Write { fd: OwnedFd, bytes: Arc<[u8]> },
}

/// Runs `transfer` on `handle`'s loop.
pub(crate) fn start<D: 'static>(handle: &LoopHandle<'static, D>, transfer: Transfer) {
    let (fd, interest, progress) = match transfer {
        Transfer::Read { fd, limit, done } => {
            (fd, Interest::READ, Progress::Read { buf: Vec::new(), limit, done })
        }
        Transfer::Write { fd, bytes } => {
            (fd, Interest::WRITE, Progress::Write { bytes, written: 0 })
        }
    };
    if let Err(error) = rustix::io::ioctl_fionbio(&fd, true) {
        tracing::warn!(%error, "clipboard transfer: cannot make the pipe non-blocking");
        return progress.end(None);
    }

    // Whichever of the pipe and the timer ends first takes the progress
    // and stops the other.
    let progress = Rc::new(Cell::new(Some(progress)));
    let timer_token = Rc::new(Cell::new(None::<RegistrationToken>));

    let (on_pipe, timer, h) = (Rc::clone(&progress), Rc::clone(&timer_token), handle.clone());
    let pipe = Generic::new(fd, interest, Mode::Level);
    let inserted = handle.insert_source(pipe, move |_, fd, _| {
        let Some(mut transfer) = on_pipe.take() else { return Ok(PostAction::Remove) };
        match transfer.step(fd) {
            Step::Again => {
                on_pipe.set(Some(transfer));
                Ok(PostAction::Continue)
            }
            Step::Done(data) => {
                if let Some(token) = timer.take() {
                    h.remove(token);
                }
                transfer.end(data);
                Ok(PostAction::Remove)
            }
        }
    });
    let pipe_token = match inserted {
        Ok(token) => token,
        Err(error) => {
            tracing::warn!(error = %error.error, "clipboard transfer: cannot watch the pipe");
            if let Some(transfer) = progress.take() {
                transfer.end(None);
            }
            return;
        }
    };

    let h = handle.clone();
    let timer = handle.insert_source(Timer::from_duration(TIMEOUT), move |_, (), _| {
        if let Some(transfer) = progress.take() {
            tracing::debug!("clipboard transfer timed out");
            h.remove(pipe_token);
            transfer.end(None);
        }
        TimeoutAction::Drop
    });
    match timer {
        Ok(token) => timer_token.set(Some(token)),
        Err(error) => tracing::warn!(error = %error.error, "clipboard transfer: no timeout"),
    }
}

enum Progress {
    Read { buf: Vec<u8>, limit: usize, done: Done },
    Write { bytes: Arc<[u8]>, written: usize },
}

enum Step {
    Again,
    Done(Option<Vec<u8>>),
}

impl Progress {
    /// Moves as much data as the pipe takes now.
    fn step(&mut self, fd: &OwnedFd) -> Step {
        match self {
            Self::Read { buf, limit, .. } => loop {
                let len = buf.len();
                buf.resize(len + CHUNK, 0);
                let read = rustix::io::read(fd, &mut buf[len..]);
                buf.truncate(len + read.as_ref().copied().unwrap_or(0));
                match read {
                    Ok(0) => return Step::Done(Some(std::mem::take(buf))),
                    Ok(_) if buf.len() > *limit => {
                        tracing::debug!(limit = *limit, "clipboard content too big, not recorded");
                        return Step::Done(None);
                    }
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(Errno::AGAIN) => return Step::Again,
                    Err(error) => {
                        tracing::debug!(%error, "clipboard read failed");
                        return Step::Done(None);
                    }
                }
            },
            Self::Write { bytes, written } => loop {
                if *written == bytes.len() {
                    return Step::Done(None);
                }
                let end = bytes.len().min(*written + CHUNK);
                match rustix::io::write(fd, &bytes[*written..end]) {
                    Ok(n) => *written += n,
                    Err(Errno::INTR) => {}
                    Err(Errno::AGAIN) => return Step::Again,
                    // The pasting client closed its end (EPIPE) or failed:
                    // nothing more to do for it.
                    Err(error) => {
                        tracing::debug!(%error, "clipboard write stopped");
                        return Step::Done(None);
                    }
                }
            },
        }
    }

    /// Hands the data read to `done`. Closing the pipe is dropping it.
    fn end(self, data: Option<Vec<u8>>) {
        if let Self::Read { done, .. } = self {
            done(data);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Instant;

    use calloop::EventLoop;
    use rustix::pipe::{PipeFlags, pipe_with};

    use super::*;

    fn run_until(event_loop: &mut EventLoop<'static, ()>, until: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !until() && Instant::now() < deadline {
            event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
        }
    }

    /// Reads `fd` with `limit`, returning where the result lands.
    fn read(
        event_loop: &EventLoop<'static, ()>,
        fd: OwnedFd,
        limit: usize,
    ) -> Rc<RefCell<Option<Option<Vec<u8>>>>> {
        let got = Rc::new(RefCell::new(None));
        let g = Rc::clone(&got);
        let done: Done = Box::new(move |data| *g.borrow_mut() = Some(data));
        start(&event_loop.handle(), Transfer::Read { fd, limit, done });
        got
    }

    #[test]
    fn a_write_and_a_read_move_more_than_a_pipe_holds() {
        let mut event_loop = EventLoop::try_new().unwrap();
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        // Bigger than the 64 KiB pipe buffer: both sides wait on each other.
        let bytes: Arc<[u8]> = (0..300_000u32).map(|i| i as u8).collect();
        start(&event_loop.handle(), Transfer::Write { fd: w, bytes: Arc::clone(&bytes) });
        let got = read(&event_loop, r, 1 << 20);
        run_until(&mut event_loop, || got.borrow().is_some());
        assert_eq!(got.borrow().clone().flatten().as_deref(), Some(&bytes[..]));
    }

    #[test]
    fn a_read_past_the_limit_gives_nothing() {
        let mut event_loop = EventLoop::try_new().unwrap();
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        start(&event_loop.handle(), Transfer::Write { fd: w, bytes: Arc::from(&[7u8; 1000][..]) });
        let got = read(&event_loop, r, 100);
        run_until(&mut event_loop, || got.borrow().is_some());
        assert_eq!(*got.borrow(), Some(None));
    }

    #[test]
    fn a_writer_that_never_closes_times_out() {
        let mut event_loop = EventLoop::try_new().unwrap();
        let (r, w) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let got = read(&event_loop, r, 100);
        let start = Instant::now();
        while got.borrow().is_none() && start.elapsed() < TIMEOUT * 2 {
            event_loop.dispatch(Some(Duration::from_millis(50)), &mut ()).unwrap();
        }
        assert_eq!(*got.borrow(), Some(None), "gave up");
        assert!(start.elapsed() >= TIMEOUT);
        drop(w);
    }
}
