//! [`Wayland`], the crate's entry point: the connection, its event queue
//! and the requests a shell makes.

use std::io::ErrorKind;
use std::ptr::NonNull;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, WaylandDisplayHandle,
};
use shellous_types::{CursorShape, Rect};
use wayland_client::backend::WaylandError as BackendError;
use wayland_client::globals::registry_queue_init;
use wayland_client::{Connection, EventQueue};

use crate::config::SurfaceConfig;
use crate::error::WaylandError;
use crate::event::WaylandEvent;
use crate::output::{OutputId, OutputInfo};
use crate::source::WaylandSource;
use crate::state::{RegionKind, WaylandState};
use crate::surface::{Surface, SurfaceId};

/// Connection to the compositor plus all protocol state.
///
/// With `calloop`, insert [`Wayland::event_source`] into the loop and keep
/// this struct in the loop's shared data. The callback must drain every
/// event, or the loop keeps waking:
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
    main_device: Option<u64>,
}

impl Wayland {
    /// Connects to `$WAYLAND_DISPLAY`, binds globals and asks which GPU the
    /// compositor uses (one roundtrip). Initial output and seat events are
    /// queued, ready for [`Wayland::next_event`].
    pub fn connect() -> Result<Self, WaylandError> {
        let connection = Connection::connect_to_env()?;

        let (global_list, mut event_queue) = registry_queue_init::<WaylandState>(&connection)?;

        let queue_handle = event_queue.handle();
        let mut state = WaylandState::new(&global_list, queue_handle)?;
        let main_device =
            crate::dmabuf::query_main_device(&global_list, &mut event_queue, &mut state)?;

        tracing::info!(
            display = std::env::var("WAYLAND_DISPLAY").as_deref().unwrap_or("wayland-0"),
            "connected to compositor"
        );

        Ok(Self { connection, event_queue, state, main_device })
    }

    /// A `calloop` source that wakes the loop when Wayland events arrive and
    /// flushes requests before the loop sleeps.
    pub fn event_source(&self) -> WaylandSource {
        WaylandSource::new(self.connection.clone(), self.state.has_events_flag())
    }

    /// Non-blocking: reads whatever is on the socket, then dispatches it.
    /// Call this when the [`WaylandSource`] fires.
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

    /// Sends queued requests now. The [`WaylandSource`] already does this
    /// before the loop sleeps; call it when not running a loop (e.g. on exit).
    pub fn flush(&self) -> Result<(), WaylandError> {
        Ok(self.connection.flush()?)
    }

    /// Pops the oldest queued event. Lets the caller borrow other state
    /// (including `self`) while handling each event.
    pub fn next_event(&mut self) -> Option<WaylandEvent> {
        self.state.pop_event()
    }

    /// The `dev_t` of the GPU the compositor renders with, from dmabuf
    /// feedback. `None` if the compositor does not say.
    pub fn main_device(&self) -> Option<u64> {
        self.main_device
    }

    pub fn create_surface(
        &mut self,
        config: impl Into<SurfaceConfig>,
    ) -> Result<SurfaceId, WaylandError> {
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
    pub fn set_opaque_region(
        &self,
        id: SurfaceId,
        rects: Option<&[Rect]>,
    ) -> Result<(), WaylandError> {
        self.state.set_region(id, RegionKind::Opaque, rects)
    }

    /// Area that receives pointer and touch input. `None` means the whole
    /// surface; `Some(&[])` makes it click-through. Applied on commit.
    pub fn set_input_region(
        &self,
        id: SurfaceId,
        rects: Option<&[Rect]>,
    ) -> Result<(), WaylandError> {
        self.state.set_region(id, RegionKind::Input, rects)
    }

    /// Shows `shape` while a pointer is over surface `id`. Does nothing if the
    /// compositor lacks `wp_cursor_shape_v1`.
    pub fn set_cursor(&self, id: SurfaceId, shape: CursorShape) {
        self.state.set_cursor(id, shape);
    }

    /// Outputs that have sent their initial info.
    pub fn outputs(&self) -> impl Iterator<Item = (OutputId, &OutputInfo)> {
        self.state.outputs().iter()
    }

    /// Whether the compositor lets clients register global shortcuts.
    /// Hyprland does (with this crate's `hyprland` feature); most
    /// compositors do not.
    pub fn supports_global_shortcuts(&self) -> bool {
        self.state.supports_global_shortcuts()
    }

    /// Offers global shortcut `app_id:id`, described by `description` in
    /// the compositor's shortcut list. The shell picks no key: the user binds
    /// one in the compositor's config (on Hyprland, the `global` dispatcher
    /// with `app_id:id`). Presses and releases arrive as
    /// [`WaylandEvent::GlobalShortcut`].
    ///
    /// Returns false, doing nothing, if the compositor has no global
    /// shortcuts. Registering the same pair twice is a no-op. The compositor
    /// ends the connection if another client already registered the same
    /// pair: use an app id no other running client uses.
    pub fn register_global_shortcut(&mut self, app_id: &str, id: &str, description: &str) -> bool {
        self.state.register_global_shortcut(app_id, id, description)
    }
}

/// So renderers (EGL, Vulkan) can use the connection.
impl HasDisplayHandle for Wayland {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = NonNull::new(self.connection().backend().display_ptr().cast())
            .ok_or(HandleError::Unavailable)?;
        let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(ptr));
        // SAFETY: `self` owns the connection, so the wl_display stays valid
        // for as long as the returned handle borrows `self`.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}
