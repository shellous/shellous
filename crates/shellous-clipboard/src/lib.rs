//! Clipboard history service for shells: what was copied, newest first, as
//! a signal, and copying an entry back onto the clipboard.
//!
//! It talks to the compositor directly, through the data-control protocol
//! (`ext-data-control-v1`, or `wlr-data-control-unstable-v1` on compositors
//! that only have that one: Hyprland, Sway, niri, river, labwc, Wayfire and
//! other wlroots-based ones), on a Wayland connection of its own. No daemon,
//! no polling: the compositor announces every new clipboard, and the data is
//! read through a pipe, a piece at a time as it arrives, never blocking the
//! loop.
//!
//! ```no_run
//! # use calloop::EventLoop;
//! use shellous_clipboard::ClipboardService;
//! use shellous_service::Service;
//!
//! # let event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
//! let clipboard = ClipboardService::default().start(&event_loop.handle())?;
//! let latest = move || {
//!     clipboard.history().with(|h| h.first().and_then(|e| e.text()).unwrap_or("").to_owned())
//! };
//! # Ok::<(), shellous_clipboard::ClipboardError>(())
//! ```
//!
//! What it records:
//! - **Text** (as UTF-8) and **images** (PNG, JPEG, WebP, as copied).
//!   Copies offering neither, such as files only, are not recorded.
//! - **Not secrets:** password managers mark what they copy
//!   (`x-kde-passwordManagerHint`), and such copies are skipped.
//! - **Within limits:** 50 entries and 64 MiB in all by default, dropping the
//!   oldest first; one copy over 16 MiB is not recorded.
//! - **In memory only.** Nothing is written to disk; the history ends with
//!   the process.
//!
//! The clipboard itself stays with the client that set it: when that client
//! exits, the clipboard empties, as usual on Wayland, but the history keeps
//! the entry, and [`Clipboard::copy`] puts it back.

mod history;
mod mime;
mod protocol;
mod transfer;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, ErrorKind};
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;

use calloop::generic::Generic;
use calloop::{Interest, LoopHandle, Mode, PostAction};
use rustix::pipe::{PipeFlags, pipe_with};
use shellous_reactive::{ReadSignal, Signal, batch, create_root, signal};
use shellous_service::Service;
use thiserror::Error;
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::history::Limits;
pub use crate::history::{Content, Entry, EntryId};
use crate::mime::{Kind, Skip};
use crate::protocol::{Device, Event, Manager, Offer, Source, State};
use crate::transfer::Transfer;

/// Errors from starting the clipboard service.
#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("cannot connect to the compositor: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland: {0}")]
    Wayland(String),

    #[error("the compositor has no seat")]
    NoSeat,

    #[error("the compositor offers no clipboard access (ext-data-control-v1 or wlr-data-control-unstable-v1)")]
    Unsupported,

    #[error("event loop: {0}")]
    Loop(calloop::Error),
}

/// The clipboard history service: what to record, and how much to keep.
#[derive(Debug, Clone)]
pub struct ClipboardService {
    max_entries: usize,
    max_entry_bytes: usize,
    max_total_bytes: usize,
    images: bool,
}

impl Default for ClipboardService {
    fn default() -> Self {
        Self { max_entries: 50, max_entry_bytes: 16 << 20, max_total_bytes: 64 << 20, images: true }
    }
}

impl ClipboardService {
    /// How many entries to keep (at least 1). Default: 50.
    pub fn max_entries(mut self, n: usize) -> Self {
        self.max_entries = n.max(1);
        self
    }

    /// The biggest copy recorded, in bytes; bigger ones are skipped.
    /// Default: 16 MiB.
    pub fn max_entry_bytes(mut self, bytes: usize) -> Self {
        self.max_entry_bytes = bytes;
        self
    }

    /// How many bytes all entries may take together, dropping the oldest
    /// past it (the newest always stays). Default: 64 MiB.
    pub fn max_total_bytes(mut self, bytes: usize) -> Self {
        self.max_total_bytes = bytes;
        self
    }

    /// Whether to record images. Default: true. Without, an image copied
    /// with a text version (a browser's alt text) records the text.
    pub fn images(mut self, on: bool) -> Self {
        self.images = on;
        self
    }
}

impl Service for ClipboardService {
    type Handle = Clipboard;
    type Error = ClipboardError;

    const NAME: &'static str = "clipboard";

    fn start<D: 'static>(
        self,
        handle: &LoopHandle<'static, D>,
    ) -> Result<Clipboard, ClipboardError> {
        let wayland = |e: &dyn fmt::Display| ClipboardError::Wayland(e.to_string());
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|e| wayland(&e))?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|_| ClipboardError::NoSeat)?;
        let manager = Manager::bind(&globals, &qh).ok_or(ClipboardError::Unsupported)?;
        let device = manager.device(&seat, &qh);
        let mut state = State::default();
        // The current clipboard arrives with the device.
        queue.roundtrip(&mut state).map_err(|e| wayland(&e))?;

        // Owned by no scope: the history lives as long as the process, like
        // the sources that update it.
        let (history, _root) = create_root(|| signal(Vec::<Entry>::new()));
        let shared = Rc::new(Shared {
            connection,
            qh,
            manager,
            device,
            io: RefCell::new(Io { queue, state }),
            history,
            limits: Limits { max_entries: self.max_entries, max_total_bytes: self.max_total_bytes },
            max_entry_bytes: self.max_entry_bytes,
            images: self.images,
            sources: RefCell::default(),
            next: Cell::new(0),
            spawn: OnceCell::new(),
        });
        let h = handle.clone();
        let _ = shared.spawn.set(Box::new(move |transfer| transfer::start(&h, transfer)));
        tracing::info!(protocol = shared.manager.protocol(), "clipboard service started");

        let fd = shared.connection.as_fd().try_clone_to_owned().map_err(|e| wayland(&e))?;
        let on_events = Rc::clone(&shared);
        handle
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), move |_, _, _| {
                match on_events.read_and_dispatch() {
                    Ok(()) => Ok(PostAction::Continue),
                    Err(error) => {
                        tracing::error!(%error, "clipboard: lost the compositor connection");
                        Ok(PostAction::Remove)
                    }
                }
            })
            .map_err(|e| ClipboardError::Loop(e.error))?;
        // Events from the roundtrip above, the current clipboard included.
        shared.handle();
        Ok(Clipboard { history: history.read_only(), shared: create_root(|| signal(shared)).0 })
    }
}

/// The event queue and what dispatching it fills, borrowed together.
struct Io {
    queue: EventQueue<State>,
    state: State,
}

/// What the loop source and the handle share.
struct Shared {
    connection: Connection,
    qh: QueueHandle<State>,
    manager: Manager,
    device: Device,
    io: RefCell<Io>,
    history: Signal<Vec<Entry>>,
    limits: Limits,
    max_entry_bytes: usize,
    images: bool,
    /// Our sources that may still be asked for data, with what they offer.
    sources: RefCell<HashMap<ObjectId, (Source, Content)>>,
    /// Counter for entry ids and for ordering copies.
    next: Cell<u64>,
    /// Starts a transfer on the loop (which has a type the service does not
    /// name).
    spawn: OnceCell<Box<dyn Fn(Transfer)>>,
}

impl Shared {
    fn next(&self) -> u64 {
        let n = self.next.get();
        self.next.set(n + 1);
        n
    }

    fn spawn(&self, transfer: Transfer) {
        if let Some(spawn) = self.spawn.get() {
            spawn(transfer);
        }
    }

    /// Reads what the compositor sent (without blocking) and handles it.
    fn read_and_dispatch(self: &Rc<Self>) -> io::Result<()> {
        {
            let mut io = self.io.borrow_mut();
            let Io { queue, state } = &mut *io;
            if let Some(guard) = queue.prepare_read() {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(io::Error::other(e)),
                }
            }
            queue.dispatch_pending(state).map_err(io::Error::other)?;
        }
        self.handle();
        Ok(())
    }

    /// Acts on the events collected while dispatching.
    fn handle(self: &Rc<Self>) {
        let events = std::mem::take(&mut self.io.borrow_mut().state.events);
        for event in events {
            match event {
                Event::Selection { offer, mimes } => self.record(offer, &mimes),
                Event::Cleared => tracing::debug!("clipboard emptied"),
                Event::Send { source, mime, fd } => {
                    let bytes = self.sources.borrow().get(&source).map(|(_, c)| c.bytes());
                    match bytes {
                        Some(bytes) => self.spawn(Transfer::Write { fd, bytes }),
                        None => tracing::debug!(%mime, "paste from a source we no longer have"),
                    }
                }
                Event::Cancelled(id) => {
                    if let Some((source, _)) = self.sources.borrow_mut().remove(&id) {
                        source.destroy();
                    }
                }
                Event::Finished => {
                    tracing::warn!("clipboard: the seat went away, the history stops updating")
                }
            }
        }
        self.flush();
    }

    /// Reads the new clipboard, if it is something to record.
    fn record(self: &Rc<Self>, offer: Offer, mimes: &[String]) {
        let (kind, mime) = match mime::choose(mimes, self.images) {
            Ok(choice) => choice,
            Err(skip) => {
                match skip {
                    Skip::Secret => tracing::debug!("clipboard: a secret, not recorded"),
                    Skip::Own => {}
                    Skip::Unsupported => tracing::debug!(?mimes, "clipboard: nothing to record"),
                }
                return offer.destroy();
            }
        };
        let (read, write) = match pipe_with(PipeFlags::CLOEXEC) {
            Ok(pipe) => pipe,
            Err(error) => {
                tracing::warn!(%error, "clipboard: no pipe to read through");
                return offer.destroy();
            }
        };
        // Sent with the request (libwayland duplicates the fd), so ours
        // closes now: the reader sees the end when the owner closes its copy.
        offer.receive(mime, write.as_fd());
        drop(write);
        offer.destroy();

        let seq = self.next();
        let mime: Arc<str> = mime.into();
        let shared = Rc::clone(self);
        let done = Box::new(move |data: Option<Vec<u8>>| {
            let Some(data) = data else { return };
            let content = match kind {
                Kind::Text => match String::from_utf8(data) {
                    Ok(text) => text,
                    Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
                },
                Kind::Image => {
                    return shared.add(seq, Content::Image { mime, bytes: data.into() });
                }
            };
            if !content.trim().is_empty() {
                shared.add(seq, Content::Text(content.into()));
            }
        });
        self.spawn(Transfer::Read { fd: read, limit: self.max_entry_bytes, done });
    }

    fn add(&self, seq: u64, content: Content) {
        let entry = Entry { id: EntryId(self.next()), content, seq };
        tracing::debug!(content = ?entry.content, "clipboard: recorded");
        batch(|| self.history.update(|h| history::insert(h, entry, self.limits)));
    }

    /// Puts entry `id` on the clipboard and at the top of the history.
    fn copy(&self, id: EntryId) {
        let content = self
            .history
            .with_untracked(|h| h.iter().find(|e| e.id == id).map(|e| e.content.clone()));
        let Some(content) = content else { return };
        let source = self.manager.source(&self.qh);
        for mime in content.offers() {
            source.offer(mime);
        }
        source.offer(mime::OWN);
        self.device.set_selection(&source);
        self.sources.borrow_mut().insert(source.id(), (source, content));
        let seq = self.next();
        batch(|| {
            self.history.update(|h| {
                history::raise(h, id, seq);
            })
        });
        self.flush();
    }

    /// Sends queued requests now: nothing else flushes this connection.
    fn flush(&self) {
        if let Err(error) = self.connection.flush()
            && !matches!(&error, WaylandError::Io(e) if e.kind() == ErrorKind::WouldBlock)
        {
            tracing::warn!(%error, "clipboard: cannot reach the compositor");
        }
    }
}

/// The clipboard history and what can be done with it. `Copy`, so closures
/// can capture it freely.
#[derive(Clone, Copy)]
pub struct Clipboard {
    history: ReadSignal<Vec<Entry>>,
    shared: Signal<Rc<Shared>>,
}

impl fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.history.with_untracked(Vec::len);
        f.debug_struct("Clipboard").field("entries", &len).finish_non_exhaustive()
    }
}

impl Clipboard {
    /// Everything recorded, newest first. Changes when something is copied
    /// (by any client), and on [`copy`](Self::copy), [`remove`](Self::remove)
    /// and [`clear`](Self::clear).
    pub fn history(&self) -> ReadSignal<Vec<Entry>> {
        self.history
    }

    /// Puts entry `id` back on the clipboard, ready to paste, and moves it
    /// to the top of the history. Nothing happens if it is gone.
    pub fn copy(&self, id: EntryId) {
        self.shared.with_untracked(|s| s.copy(id));
    }

    /// Forgets entry `id`. What is on the clipboard stays there.
    pub fn remove(&self, id: EntryId) {
        self.shared.with_untracked(|s| s.history.update(|h| h.retain(|e| e.id != id)));
    }

    /// Forgets every entry. What is on the clipboard stays there.
    pub fn clear(&self) {
        self.shared.with_untracked(|s| s.history.set(Vec::new()));
    }
}
