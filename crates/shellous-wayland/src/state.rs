//! [`WaylandState`], the dispatch target of every protocol object: globals,
//! surfaces, outputs, seats and the queue of events for the app. Also the
//! registry (seats and outputs coming and going) and frame callbacks.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use shellous_types::{CursorShape, Rect};
use wayland_client::globals::{GlobalList, GlobalListContents};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};

use crate::config::SurfaceConfig;
use crate::error::WaylandError;
use crate::event::WaylandEvent;
use crate::globals::Globals;
use crate::output::{OutputId, OutputManager};
use crate::seat::{Seat, SeatId, SeatManager};
use crate::surface::{Configure, Ctx, Surface, SurfaceId, SurfaceManager};

pub(crate) struct WaylandState {
    queue_handle: QueueHandle<Self>,
    globals: Globals,
    surfaces: SurfaceManager,
    outputs: OutputManager,
    seats: SeatManager,
    events: VecDeque<WaylandEvent>,
    /// True while `events` is non-empty. Shared with `WaylandSource`, so the
    /// loop never sleeps while events wait in the queue.
    has_events: Rc<Cell<bool>>,
    /// From dmabuf feedback during `connect`.
    main_device: Option<u64>,
    #[cfg(feature = "hyprland")]
    shortcuts: crate::shortcuts::GlobalShortcuts,
}

/// Region kinds a surface can set; see `wl_surface.set_opaque_region`.
#[derive(Clone, Copy)]
pub(crate) enum RegionKind {
    Opaque,
    Input,
}

impl WaylandState {
    pub(crate) fn new(
        global_list: &GlobalList,
        queue_handle: QueueHandle<Self>,
    ) -> Result<Self, WaylandError> {
        let globals = Globals::new(global_list, &queue_handle)?;
        #[cfg(feature = "hyprland")]
        let shortcuts =
            crate::shortcuts::GlobalShortcuts::new(global_list.bind(&queue_handle, 1..=1, ()).ok());
        let mut state = Self {
            queue_handle,
            globals,
            surfaces: SurfaceManager::default(),
            outputs: OutputManager::default(),
            seats: SeatManager::default(),
            events: VecDeque::new(),
            has_events: Rc::new(Cell::new(false)),
            main_device: None,
            #[cfg(feature = "hyprland")]
            shortcuts,
        };

        // Seats and outputs can come and go, so they are bound one by one,
        // here for the initial ones and in the registry handler for later ones.
        let registry = global_list.registry();
        global_list.contents().with_list(|list| {
            for g in list {
                state.bind_global(registry, g.name, &g.interface, g.version);
            }
        });

        Ok(state)
    }

    /// Binds a hot-pluggable global (seat or output). Other interfaces are ignored.
    pub(crate) fn bind_global(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        interface: &str,
        version: u32,
    ) {
        if interface == WlSeat::interface().name {
            tracing::debug!(name, version, "binding wl_seat");
            self.seats.bind(registry, name, version, &self.queue_handle);
        } else if interface == WlOutput::interface().name {
            tracing::debug!(name, version, "binding wl_output");
            self.outputs.bind(registry, name, version, &self.queue_handle);
        } else {
            tracing::trace!(name, interface, version, "global ignored");
        }
    }

    /// Handles `wl_registry.global_remove`. Seat and output ids share the name space.
    pub(crate) fn remove_global(&mut self, name: u32) {
        tracing::debug!(name, "global removed");
        if let Some(announced) = self.seats.remove(SeatId(name)) {
            if announced {
                self.push_event(WaylandEvent::SeatRemoved { id: SeatId(name) });
            }
        } else if let Some(announced) = self.outputs.remove(OutputId(name))
            && announced
        {
            self.push_event(WaylandEvent::OutputRemoved { id: OutputId(name) });
        }
    }

    pub(crate) fn create_surface(
        &mut self,
        config: SurfaceConfig,
    ) -> Result<SurfaceId, WaylandError> {
        let ctx = Ctx { globals: &self.globals, outputs: &self.outputs, qh: &self.queue_handle };
        let role = config.role_name();
        let id = self.surfaces.create(&ctx, config)?;
        tracing::debug!(?id, role, "surface created");
        Ok(id)
    }

    pub(crate) fn destroy_surface(&mut self, id: SurfaceId) -> Result<(), WaylandError> {
        tracing::debug!(?id, "surface destroyed");
        self.surfaces.remove(id).ok_or(WaylandError::SurfaceNotFound(id))?.destroy();
        Ok(())
    }

    pub(crate) fn supports_global_shortcuts(&self) -> bool {
        #[cfg(feature = "hyprland")]
        return self.shortcuts.is_supported();
        #[cfg(not(feature = "hyprland"))]
        false
    }

    #[cfg_attr(not(feature = "hyprland"), allow(unused_variables))]
    pub(crate) fn register_global_shortcut(
        &mut self,
        app_id: &str,
        id: &str,
        description: &str,
    ) -> bool {
        #[cfg(feature = "hyprland")]
        return self.shortcuts.register(&self.queue_handle, app_id, id, description);
        #[cfg(not(feature = "hyprland"))]
        false
    }

    pub(crate) fn surface(&self, id: SurfaceId) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    pub(crate) fn surface_mut(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        self.surfaces.get_mut(id)
    }

    fn existing_surface(&self, id: SurfaceId) -> Result<&Surface, WaylandError> {
        self.surfaces.get(id).ok_or(WaylandError::SurfaceNotFound(id))
    }

    /// Asks for a frame callback. Returns false if one is already pending.
    /// Takes effect on the next commit.
    pub(crate) fn request_frame(&mut self, id: SurfaceId) -> Result<bool, WaylandError> {
        let surface = self.surfaces.get_mut(id).ok_or(WaylandError::SurfaceNotFound(id))?;
        if surface.frame_pending() {
            tracing::trace!(?id, "frame already pending");
            return Ok(false);
        }
        surface.wl_surface().frame(&self.queue_handle, id);
        surface.set_frame_pending(true);
        Ok(true)
    }

    pub(crate) fn commit(&self, id: SurfaceId) -> Result<(), WaylandError> {
        self.existing_surface(id)?.wl_surface().commit();
        Ok(())
    }

    /// Sets the opaque or input region. `None` resets it to the protocol
    /// default (opaque: empty, input: whole surface). Applied on next commit.
    pub(crate) fn set_region(
        &self,
        id: SurfaceId,
        kind: RegionKind,
        rects: Option<&[Rect]>,
    ) -> Result<(), WaylandError> {
        let wl_surface = self.existing_surface(id)?.wl_surface();

        let region = rects.map(|rects| {
            let region = self.globals.compositor.create_region(&self.queue_handle, ());
            for r in rects {
                region.add(r.x, r.y, clamp_i32(r.width), clamp_i32(r.height));
            }
            region
        });

        match kind {
            RegionKind::Opaque => wl_surface.set_opaque_region(region.as_ref()),
            RegionKind::Input => wl_surface.set_input_region(region.as_ref()),
        }

        // The surface copies the region, so it can be destroyed right away.
        if let Some(region) = region {
            region.destroy();
        }
        Ok(())
    }

    pub(crate) fn finish_configure(&mut self, id: SurfaceId, c: Configure) {
        let Some(surface) = self.surfaces.get_mut(id) else { return };
        let size = surface.apply_configure(c);
        // No commit here: the renderer commits together with a buffer.
        self.push_event(WaylandEvent::SurfaceConfigured { id, size });
    }

    pub(crate) fn request_close(&mut self, id: SurfaceId) {
        if let Some(s) = self.surfaces.get_mut(id) {
            s.mark_closed();
        }
        self.push_event(WaylandEvent::SurfaceCloseRequested { id });
    }

    pub(crate) fn outputs(&self) -> &OutputManager {
        &self.outputs
    }

    pub(crate) fn outputs_mut(&mut self) -> &mut OutputManager {
        &mut self.outputs
    }

    /// Fractional scale needs a viewport to apply the scale, so it counts
    /// only when both globals exist.
    pub(crate) fn uses_fractional_scale(&self) -> bool {
        self.globals.fractional_scale.is_some() && self.globals.viewporter.is_some()
    }

    pub(crate) fn has_viewporter(&self) -> bool {
        self.globals.viewporter.is_some()
    }

    pub(crate) fn push_event(&mut self, event: WaylandEvent) {
        if event.is_frequent() {
            tracing::trace!(?event, "queued");
        } else {
            tracing::debug!(?event, "queued");
        }
        self.events.push_back(event);
        self.has_events.set(true);
    }

    pub(crate) fn pop_event(&mut self) -> Option<WaylandEvent> {
        let event = self.events.pop_front();
        if self.events.is_empty() {
            self.has_events.set(false);
        }
        event
    }

    pub(crate) fn has_events_flag(&self) -> Rc<Cell<bool>> {
        Rc::clone(&self.has_events)
    }

    pub(crate) fn set_main_device(&mut self, device: u64) {
        self.main_device = Some(device);
    }

    pub(crate) fn take_main_device(&mut self) -> Option<u64> {
        self.main_device.take()
    }

    pub(crate) fn get_seat_mut(&mut self, id: SeatId) -> Option<&mut Seat> {
        self.seats.get_mut(id)
    }

    /// Split borrow: a seat plus the globals it may need to create devices.
    pub(crate) fn seat_and_globals(&mut self, id: SeatId) -> Option<(&mut Seat, &Globals)> {
        Some((self.seats.get_mut(id)?, &self.globals))
    }

    pub(crate) fn set_cursor(&self, surface: SurfaceId, shape: CursorShape) {
        for seat in self.seats.iter().filter(|s| s.pointer_focus == Some(surface)) {
            seat.set_cursor(shape);
        }
    }
}

fn clamp_i32(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

impl Dispatch<WlCallback, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlCallback,
        event: wl_callback::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let wl_callback::Event::Done { callback_data: time } = event else { return };
        // The surface may have been destroyed while the callback was in flight.
        let Some(surface) = state.surfaces.get_mut(*id) else { return };
        surface.set_frame_pending(false);
        state.push_event(WaylandEvent::SurfaceFrameReady { id: *id, time });
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _udata: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                state.bind_global(registry, name, &interface, version);
            }

            wl_registry::Event::GlobalRemove { name } => state.remove_global(name),

            // `wl_registry::Event` is non-exhaustive.
            _ => {}
        }
    }
}

delegate_noop!(WaylandState: WlCompositor);
delegate_noop!(WaylandState: WlRegion);
