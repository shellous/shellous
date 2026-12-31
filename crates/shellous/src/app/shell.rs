//! `Shell`, what callbacks act on, and `Frame`, one surface being drawn.

use std::rc::Rc;

use calloop::LoopSignal;
use shellous_gfx::{GfxError, Gpu, GpuSurface, gl};
use shellous_reactive::Observer;
use shellous_ui::{Ui, View};
use shellous_wayland::{
    Rect, Rgba, ScrollSource, Size, SurfaceConfig, SurfaceId, Wayland, WaylandEvent,
};
use slotmap::SecondaryMap;

use super::RedrawQueue;
use crate::error::Error;
use crate::repaint::DamageHistory;

/// Render state of one surface.
pub(super) struct Slot {
    /// Created on the first configure, when the size is known.
    pub(super) gpu: Option<GpuSurface>,
    /// Tracks what `on_draw` read; a change queues a redraw.
    pub(super) observer: Observer,
    pub(super) dirty: bool,
    /// The last draw asked for another frame.
    pub(super) animating: bool,
    /// Mounted view, drawn before `on_draw`.
    pub(super) ui: Option<Ui>,
    /// Damage of the last frame, reused so presenting does not allocate.
    pub(super) damage: Vec<Rect>,
    /// What the last presented frames changed, newest first, for
    /// repainting by buffer age (`None`: nothing).
    pub(super) history: DamageHistory,
    /// Opaque region last sent: whether the view was opaque, at what size.
    pub(super) opaque: Option<(bool, Size)>,
}

/// Everything a callback can act on: surfaces, the Wayland connection, the loop.
///
/// Field order is drop order: GPU surfaces, then the GPU, then the Wayland
/// connection they draw on.
pub struct Shell {
    pub(super) slots: SecondaryMap<SurfaceId, Slot>,
    pub(super) gpu: Gpu,
    pub(super) wayland: Wayland,
    pub(super) redraws: RedrawQueue,
    pub(super) signal: LoopSignal,
}

impl Shell {
    /// Creates a layer surface or window. It is drawn once the compositor
    /// configures it.
    pub fn create_surface(&mut self, config: impl Into<SurfaceConfig>) -> Result<SurfaceId, Error> {
        let id = self.wayland.create_surface(config)?;
        let redraws = Rc::clone(&self.redraws);
        let observer = Observer::new(move || redraws.borrow_mut().push(id));
        self.slots.insert(
            id,
            Slot {
                gpu: None,
                observer,
                dirty: false,
                animating: false,
                ui: None,
                damage: Vec::new(),
                history: DamageHistory::default(),
                opaque: None,
            },
        );
        Ok(id)
    }

    /// Shows `view` on surface `id`, replacing any view mounted before.
    ///
    /// The view is built once. After that, a change to a value one of its
    /// props is bound to updates that prop and redraws the surface: no
    /// rebuild. Pointer hover and clicks are routed to it, and the surface's
    /// opaque region follows the view's root background. The input region
    /// follows what the view paints or handles the pointer in: clicks on
    /// transparent parts reach the surface below, so a surface can be taller
    /// than its exclusive zone (for decorations hanging below a bar) without
    /// blocking clicks there. The surface is cleared to transparent before
    /// the view draws, then [`App::on_draw`](super::App::on_draw) (if set) draws on top.
    pub fn mount(&mut self, id: SurfaceId, view: impl View) -> Result<(), Error> {
        let slot = self.slots.get_mut(id).ok_or(Error::SurfaceNotFound(id))?;
        // The old view's scope is disposed when it drops.
        let mut ui = Ui::new(view);
        let redraws = Rc::clone(&self.redraws);
        ui.on_invalidate(move || redraws.borrow_mut().push(id));
        slot.ui = Some(ui);
        slot.opaque = None;
        slot.dirty = true;
        Ok(())
    }

    /// Removes the view mounted on `id`, if any.
    pub fn unmount(&mut self, id: SurfaceId) {
        let Some(slot) = self.slots.get_mut(id) else { return };
        slot.dirty = true;
        if slot.ui.take().is_some() {
            slot.opaque = None;
            self.reset_regions(id);
        }
    }

    /// Back to the defaults: nothing opaque, input everywhere.
    fn reset_regions(&self, id: SurfaceId) {
        let reset = self
            .wayland
            .set_opaque_region(id, None)
            .and_then(|()| self.wayland.set_input_region(id, None));
        if let Err(error) = reset {
            tracing::warn!(?id, %error, "resetting surface regions failed");
        }
    }

    /// Destroys a surface and its GPU buffer.
    pub fn destroy_surface(&mut self, id: SurfaceId) -> Result<(), Error> {
        // The GPU surface must go before the wl_surface it draws on.
        let slot = self.slots.remove(id).ok_or(Error::SurfaceNotFound(id))?;
        slot.observer.dispose();
        drop(slot);
        self.wayland.destroy_surface(id)?;
        Ok(())
    }

    /// Draws `id` again on the next loop iteration. Not needed for changes to
    /// signals the draw callback read: those redraw on their own.
    pub fn request_redraw(&mut self, id: SurfaceId) {
        if let Some(slot) = self.slots.get_mut(id) {
            slot.dirty = true;
        }
    }

    /// Surfaces created through this shell that still exist.
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.slots.keys()
    }

    /// The compositor connection: regions, outputs, surface state.
    pub fn wayland(&self) -> &Wayland {
        &self.wayland
    }

    /// Mutable access for requests the shell does not wrap. Destroy surfaces
    /// through [`Shell::destroy_surface`], not through this.
    pub fn wayland_mut(&mut self) -> &mut Wayland {
        &mut self.wayland
    }

    /// The GPU, for custom GL work outside [`Frame`].
    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// Stops [`App::run`](super::App::run) after the current iteration.
    pub fn stop(&self) {
        self.signal.stop();
    }

    /// Creates the GPU buffer at the surface's buffer size, or resizes it.
    fn sync_buffer(&mut self, id: SurfaceId) -> Result<(), Error> {
        let (Some(slot), Some(surface)) = (self.slots.get_mut(id), self.wayland.surface(id)) else {
            return Ok(());
        };
        let size = surface.buffer_size();
        if size.is_empty() {
            return Ok(()); // scale arrived before the first configure
        }
        match &mut slot.gpu {
            Some(gpu) => gpu.resize(size)?,
            // SAFETY: the GpuSurface lives in `slots`, which drops before
            // `wayland`, and `destroy_surface` drops it before the wl_surface.
            None => slot.gpu = Some(unsafe { self.gpu.create_surface(surface, size) }?),
        }
        slot.dirty = true;
        Ok(())
    }

    /// Sends the cursor the view wants over `id`, if it changed.
    fn sync_cursor(&mut self, id: SurfaceId) {
        let Some(ui) = self.slots.get_mut(id).and_then(|s| s.ui.as_mut()) else { return };
        if let Some(shape) = ui.cursor_changed() {
            self.wayland.set_cursor(id, shape);
        }
    }

    /// Library-side handling, before the user sees the event.
    pub(super) fn preprocess(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        match *event {
            WaylandEvent::SurfaceConfigured { id, .. }
            | WaylandEvent::SurfaceScaleChanged { id, .. } => {
                self.sync_buffer(id)?;
            }
            WaylandEvent::SurfaceFrameReady { id, .. } => {
                if let Some(slot) = self.slots.get_mut(id) {
                    slot.dirty |= slot.animating;
                }
            }
            // Pointer input goes to the mounted view. Handlers write signals;
            // the batch around event handling applies them once.
            WaylandEvent::PointerEnter { surface, x, y, .. }
            | WaylandEvent::PointerMotion { surface, x, y, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    ui.pointer_move(x, y);
                }
                self.sync_cursor(surface);
            }
            WaylandEvent::PointerLeave { surface, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    ui.pointer_leave();
                }
            }
            WaylandEvent::PointerButton { surface, button, pressed, time, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    ui.pointer_button(button, pressed, time);
                }
                self.sync_cursor(surface);
            }
            WaylandEvent::PointerScroll { surface, dx, dy, source, stop, time, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    if dx != 0.0 || dy != 0.0 {
                        ui.scroll(dx, dy, source == ScrollSource::Wheel, time);
                    }
                    if stop {
                        ui.scroll_end(time);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn ui_mut(&mut self, id: SurfaceId) -> Option<&mut Ui> {
        self.slots.get_mut(id)?.ui.as_mut()
    }
}

/// One surface being drawn. Passed to the [`App::on_draw`](super::App::on_draw) callback, with
/// the surface's GL context current.
///
/// Signals read while drawing are tracked: when one changes, this surface is
/// drawn again. Nothing else needs to be wired up.
pub struct Frame<'a> {
    pub(super) id: SurfaceId,
    pub(super) gpu: &'a Gpu,
    pub(super) surface: &'a GpuSurface,
    pub(super) size: Size,
    pub(super) scale: f64,
    pub(super) animate: bool,
}

impl Frame<'_> {
    pub fn id(&self) -> SurfaceId {
        self.id
    }

    /// Logical size, as configured by the compositor.
    pub fn size(&self) -> Size {
        self.size
    }

    /// Buffer size in pixels: `size * scale`. GL coordinates use this.
    pub fn buffer_size(&self) -> Size {
        self.surface.size()
    }

    /// Buffer pixels per logical pixel.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Fills the surface with `color`.
    pub fn clear(&self, color: Rgba) -> Result<(), GfxError> {
        self.gpu.clear(self.surface, color)
    }

    /// Raw GLES 3.0 functions for custom drawing. The context is current.
    pub fn gl(&self) -> &gl::Gles2 {
        self.gpu.gl()
    }

    /// Draws this surface again on the next display refresh, for animations.
    /// Call it on every frame the animation still runs; stop calling it and
    /// the surface goes idle.
    pub fn animate(&mut self) {
        self.animate = true;
    }
}
