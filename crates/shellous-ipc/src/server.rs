//! The listening side: a socket on the shell's calloop loop. No threads;
//! a client that is slow to send only holds its own connection.

use std::cell::{Cell, RefCell};
use std::fs::{self, DirBuilder};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use calloop::generic::Generic;
use calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::{IpcError, MAX_REQUEST, Reply, Request};

/// Connections served at once; more are closed right away.
const MAX_CONNECTIONS: usize = 16;

type Handler<D> = Rc<RefCell<dyn FnMut(Request, &mut D) -> Reply>>;

/// A listening socket. Dropping it stops listening and removes the socket
/// file.
pub struct Server {
    path: PathBuf,
    stop: Option<Box<dyn FnOnce()>>,
}

impl Server {
    /// Listens at `path`, answering each request with `handler`, which runs
    /// on the loop with the loop's data.
    ///
    /// Errors with [`IpcError::Taken`] (named after the file) if a live
    /// server already listens there. A socket file left by a shell that
    /// died is replaced. The parent directory is created, private to the
    /// user.
    pub fn bind<D: 'static>(
        handle: &LoopHandle<'static, D>,
        path: &Path,
        handler: impl FnMut(Request, &mut D) -> Reply + 'static,
    ) -> Result<Self, IpcError> {
        let listener = listen(path)?;
        listener.set_nonblocking(true)?;
        let handler: Handler<D> = Rc::new(RefCell::new(handler));
        let open = Rc::new(Cell::new(0usize));

        let accept_handle = handle.clone();
        let source = Generic::new(listener, Interest::READ, Mode::Level);
        let token = handle
            .insert_source(source, move |_, listener, _| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            serve(&accept_handle, stream, Rc::clone(&handler), Rc::clone(&open))
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                        Err(error) => {
                            tracing::warn!(%error, "ipc: accept failed");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| IpcError::Io(std::io::Error::other(e.error)))?;

        let handle = handle.clone();
        let stop = Box::new(move || handle.remove(token)) as Box<dyn FnOnce()>;
        tracing::debug!(?path, "ipc: listening");
        Ok(Self { path: path.to_owned(), stop: Some(stop) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
        // Gone once nobody listens: clients then skip it at once.
        let _ = fs::remove_file(&self.path);
    }
}

/// Binds `path`, replacing a socket file nobody listens on.
fn listen(path: &Path) -> Result<UnixListener, IpcError> {
    if let Some(dir) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    match UnixListener::bind(path) {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == ErrorKind::AddrInUse => {
            if UnixStream::connect(path).is_ok() {
                let name =
                    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                return Err(IpcError::Taken(name));
            }
            // Left by a shell that died.
            fs::remove_file(path)?;
            Ok(UnixListener::bind(path)?)
        }
        Err(error) => Err(error.into()),
    }
}

/// One connection: reading the request, then writing the reply.
enum Phase {
    Reading(Vec<u8>),
    /// The encoded reply and how much of it is written.
    Writing(Vec<u8>, usize),
}

/// Counts a connection as open while it lives.
struct Open(Rc<Cell<usize>>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Reads one request from `stream` on the loop, answers it, closes. Never
/// blocks: the socket is watched edge-triggered for both directions, each
/// wake-up reads or writes as far as the socket allows, and the rest waits
/// for the next one. A client that never reads its reply only holds its own
/// connection (one of `MAX_CONNECTIONS`).
fn serve<D: 'static>(
    handle: &LoopHandle<'static, D>,
    stream: UnixStream,
    handler: Handler<D>,
    open: Rc<Cell<usize>>,
) {
    if open.get() >= MAX_CONNECTIONS || stream.set_nonblocking(true).is_err() {
        return; // dropped: closed
    }
    open.set(open.get() + 1);
    // Dropped with the source, however the connection ends.
    let counted = Open(open);
    let mut phase = Phase::Reading(Vec::new());
    let source = Generic::new(stream, Interest::BOTH, Mode::Edge);
    let inserted = handle.insert_source(source, move |_, stream, data| {
        let _ = &counted;
        let mut stream: &UnixStream = stream;
        loop {
            match &mut phase {
                Phase::Reading(request) => {
                    let mut chunk = [0u8; 4096];
                    let reply = match stream.read(&mut chunk) {
                        // The client shut down writing: the request is complete.
                        Ok(0) => match Request::decode(request) {
                            Ok(request) => (handler.borrow_mut())(request, data),
                            Err(error) => Reply::Error(error.to_string()),
                        },
                        Ok(n) if request.len() + n > MAX_REQUEST => {
                            Reply::Error("request too long".into())
                        }
                        Ok(n) => {
                            request.extend_from_slice(&chunk[..n]);
                            continue;
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            return Ok(PostAction::Continue);
                        }
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        // Removing the source drops the stream, which closes it.
                        Err(_) => return Ok(PostAction::Remove),
                    };
                    phase = Phase::Writing(reply.encode(), 0);
                }
                Phase::Writing(reply, written) => match stream.write(&reply[*written..]) {
                    Ok(n) => {
                        *written += n;
                        if *written == reply.len() {
                            return Ok(PostAction::Remove);
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        return Ok(PostAction::Continue);
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return Ok(PostAction::Remove),
                },
            }
        }
    });
    if let Err(error) = inserted {
        tracing::warn!(error = %error.error, "ipc: cannot watch connection");
    }
}
