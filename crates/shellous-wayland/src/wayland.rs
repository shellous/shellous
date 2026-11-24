use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd};

use shellous_types::Rect;
use wayland_client::backend::WaylandError as BackendError;
use wayland_client::globals::registry_queue_init;
use wayland_client::{Connection, EventQueue};

use crate::event::WaylandEvent;
use crate::output::{OutputId, OutputInfo};
use crate::source::WaylandSource;
use crate::{Surface, SurfaceConfig};
use crate::state::{RegionKind, WaylandState};
use crate::surface::SurfaceId;
use crate::error::WaylandError;

/// Connection to the compositor plus all protocol state.
///
/// With `calloop`, insert [`Wayland::event_source`] into the loop and keep
/// this struct in the loop's shared data:
///
/// ```ignore
/// handle.insert_source(app.wayland.event_source(), |(), _, app: &mut App| {
///     app.wayland.read_and_dispatch()?;
///     while let Some(event) = app.wayland.next_event() {
///         app.handle(event);
///     }
///     Ok(())
/// })?;
/// ```
pub struct Wayland {
    connection: Connection,
    event_queue: EventQueue<WaylandState>,
    state: WaylandState,
}

impl Wayland {
    pub fn connect() -> Result<Self, WaylandError> {
        let connection = Connection::connect_to_env()?;

        let (global_list, event_queue) =
            registry_queue_init::<WaylandState>(&connection)?;

        let queue_handle = event_queue.handle();
        let state = WaylandState::new(&global_list, queue_handle)?;

        tracing::info!(
            display = std::env::var("WAYLAND_DISPLAY").as_deref().unwrap_or("wayland-0"),
            "connected to compositor"
        );

        Ok(Self {
            connection,
            event_queue,
            state,
        })
    }

    /// A `calloop` source that wakes the loop when Wayland events arrive and
    /// flushes requests before the loop sleeps.
    pub fn event_source(&self) -> WaylandSource {
        WaylandSource::new(self.connection.clone())
    }

    pub fn dispatch_pending(&mut self) -> Result<usize, WaylandError> {
        Ok(self.event_queue.dispatch_pending(&mut self.state)?)
    }

    pub fn blocking_dispatch(&mut self) -> Result<usize, WaylandError> {
        Ok(self.event_queue.blocking_dispatch(&mut self.state)?)
    }

    /// Non-blocking: reads whatever is on the socket, then dispatches it.
    /// Call this when the fd from `as_fd()` becomes readable.
    pub fn read_and_dispatch(&mut self) -> Result<usize, WaylandError> {
        if let Some(guard) = self.event_queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                // Nothing to read: a spurious wakeup, not an error.
                Err(BackendError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {
                    tracing::trace!("spurious wakeup, nothing to read");
                }
                Err(e) => {
                    tracing::error!(error = %e, "reading the Wayland socket failed");
                    return Err(e.into());
                }
            }
        }
        Ok(self.event_queue.dispatch_pending(&mut self.state)?)
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn flush(&self) -> Result<(), WaylandError> {
        Ok(self.connection.flush()?)
    }

    /// Pops the oldest queued event. Lets the caller borrow other state
    /// (including `self`) while handling each event.
    pub fn next_event(&mut self) -> Option<WaylandEvent> {
        self.state.pop_event()
    }

    /// Returns every event queued since the last call, in arrival order.
    pub fn poll_events(&mut self) -> impl Iterator<Item = WaylandEvent> + '_ {
        self.state.drain_events()
    }

    pub fn create_surface(&mut self, config: impl Into<SurfaceConfig>) -> Result<SurfaceId, WaylandError> {
        self.state.create_surface(config.into())
    }

    pub fn destroy_surface(&mut self, id: SurfaceId) -> Result<(), WaylandError> {
        self.state.destroy_surface(id)
    }

    pub fn surface(&self, id: SurfaceId) -> Option<&Surface> {
        self.state.surface(id)
    }

    /// Requests a [`WaylandEvent::SurfaceFrameReady`] for the next frame.
    /// Takes effect on the next commit. Returns false if one is already pending.
    pub fn request_frame(&mut self, id: SurfaceId) -> Result<bool, WaylandError> {
        self.state.request_frame(id)
    }

    /// Applies pending surface state (buffer, damage, regions, frame request).
    pub fn commit(&self, id: SurfaceId) -> Result<(), WaylandError> {
        self.state.commit(id)
    }

    /// Area the compositor can treat as fully opaque, so it skips drawing
    /// what is behind it. `None` means nothing is opaque. Applied on commit.
    pub fn set_opaque_region(&self, id: SurfaceId, rects: Option<&[Rect]>) -> Result<(), WaylandError> {
        self.state.set_region(id, RegionKind::Opaque, rects)
    }

    /// Area that receives pointer and touch input. `None` means the whole
    /// surface; `Some(&[])` makes it click-through. Applied on commit.
    pub fn set_input_region(&self, id: SurfaceId, rects: Option<&[Rect]>) -> Result<(), WaylandError> {
        self.state.set_region(id, RegionKind::Input, rects)
    }

    /// Outputs that have sent their initial info.
    pub fn outputs(&self) -> impl Iterator<Item = (OutputId, &OutputInfo)> {
        self.state.outputs().iter()
    }
}

impl AsFd for Wayland {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.connection.as_fd()
    }
}
