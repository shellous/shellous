//! The shell runner: event loop + Wayland + GPU + reactive redraws.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, EventSource, LoopHandle, LoopSignal, RegistrationToken};
use shellous_gfx::{GfxError, Gpu, GpuOptions, GpuSurface, gl};
use shellous_reactive::{Observer, ReadSignal, Signal, batch, signal};
use shellous_service::Service;
use shellous_ui::{Damage, Ui, View};
use shellous_wayland::{
    IntoSurfaceConfig, KeyEvent, KeyState, LayerConfigBuilder, OutputId, OutputInfo, Rect, Rgba,
    ScrollSource, SeatId, Size, SurfaceConfig, SurfaceId, Wayland, WaylandError, WaylandEvent,
};
use slotmap::SecondaryMap;

use crate::action::Actions;
use crate::error::{BoxError, Error};
use crate::repaint::{DamageHistory, changed_rect};

type EventFn<D> = Box<dyn FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError>>;
type DrawFn<D> = Box<dyn FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError>>;
type MountFn = Box<dyn Fn(&mut Shell, SurfaceId, ReadSignal<OutputInfo>) -> Result<(), Error>>;
type ConfigFn = Box<dyn Fn() -> Result<SurfaceConfig, WaylandError>>;
type MountViewFn = Box<dyn Fn(&mut Shell, SurfaceId) -> Result<(), Error>>;

/// Surfaces that need drawing. Filled by view invalidations and observer
/// callbacks (inside reactive flushes), drained before rendering.
type RedrawQueue = Rc<RefCell<Vec<SurfaceId>>>;

/// What the last frame of a mounted view changed.
#[derive(Clone, Copy, PartialEq)]
enum Changed {
    Nothing,
    /// The rects are in `Slot::damage`.
    Regions,
    Everything,
}

/// Render state of one surface.
struct Slot {
    /// Created on the first configure, when the size is known.
    gpu: Option<GpuSurface>,
    /// Tracks what `on_draw` read; a change queues a redraw.
    observer: Observer,
    dirty: bool,
    /// The last draw asked for another frame.
    animating: bool,
    /// Mounted view, drawn before `on_draw`.
    ui: Option<Ui>,
    /// Damage of the last frame, reused so presenting does not allocate.
    damage: Vec<Rect>,
    /// What the last presented frames changed, newest first, for
    /// repainting by buffer age (`None`: nothing).
    history: DamageHistory,
    /// Opaque region last sent: whether the view was opaque, at what size.
    opaque: Option<(bool, Size)>,
}

/// Surfaces created by [`App::per_output`].
struct PerOutput {
    config: Box<dyn Fn(&OutputInfo) -> LayerConfigBuilder>,
    mount: MountFn,
    surfaces: HashMap<OutputId, (SurfaceId, Signal<OutputInfo>)>,
}

impl PerOutput {
    /// Creates, updates or destroys this set's surface for the output an
    /// event is about.
    fn handle(&mut self, shell: &mut Shell, event: &WaylandEvent) -> Result<(), Error> {
        let closed = match event {
            WaylandEvent::OutputAdded { id, info } => {
                let config = (self.config)(info).output(Some(*id)).build()?;
                let surface = shell.create_surface(config)?;
                // Not owned by any scope: disposed when the output goes.
                let info_signal = signal(info.clone());
                if let Err(error) = (self.mount)(shell, surface, info_signal.read_only()) {
                    info_signal.dispose();
                    shell.destroy_surface(surface)?;
                    return Err(error);
                }
                self.surfaces.insert(*id, (surface, info_signal));
                None
            }
            WaylandEvent::OutputChanged { id, info } => {
                if let Some((_, info_signal)) = self.surfaces.get(id) {
                    info_signal.set_if_changed(info.clone());
                }
                None
            }
            WaylandEvent::OutputRemoved { id } => Some(*id),
            WaylandEvent::SurfaceCloseRequested { id } => self
                .surfaces
                .iter()
                .find(|(_, (surface, _))| surface == id)
                .map(|(output, _)| *output),
            _ => None,
        };
        if let Some((surface, info_signal)) =
            closed.and_then(|output| self.surfaces.remove(&output))
        {
            shell.destroy_surface(surface)?;
            info_signal.dispose();
        }
        Ok(())
    }
}

/// Surfaces created by [`App::surface_when`]: each exists while its signal
/// is true.
#[derive(Default)]
struct Toggled {
    entries: Vec<ToggledSurface>,
    /// Set when an `open` signal changed: the entries need syncing. Signal
    /// subscriptions run inside reactive flushes, where the shell cannot be
    /// borrowed, so they only raise this.
    changed: Rc<Cell<bool>>,
}

struct ToggledSurface {
    open: Signal<bool>,
    config: ConfigFn,
    mount: MountViewFn,
    surface: Option<SurfaceId>,
}

impl ToggledSurface {
    fn create(&self, shell: &mut Shell) -> Result<SurfaceId, Error> {
        let id = shell.create_surface((self.config)()?)?;
        if let Err(error) = (self.mount)(shell, id) {
            shell.destroy_surface(id)?;
            return Err(error);
        }
        Ok(id)
    }
}

/// Everything a callback can act on: surfaces, the Wayland connection, the loop.
///
/// Field order is drop order: GPU surfaces, then the GPU, then the Wayland
/// connection they draw on.
pub struct Shell {
    slots: SecondaryMap<SurfaceId, Slot>,
    gpu: Gpu,
    wayland: Wayland,
    redraws: RedrawQueue,
    signal: LoopSignal,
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
    /// the view draws, then [`App::on_draw`] (if set) draws on top.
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

    /// Stops [`App::run`] after the current iteration.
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

    /// Library-side handling, before the user sees the event.
    fn preprocess(&mut self, event: &WaylandEvent) -> Result<(), Error> {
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
            }
            WaylandEvent::PointerLeave { surface, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    ui.pointer_leave();
                }
            }
            WaylandEvent::PointerButton { surface, button, pressed, .. } => {
                if let Some(ui) = self.ui_mut(surface) {
                    ui.pointer_button(button, pressed);
                }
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

    fn ui_mut(&mut self, id: SurfaceId) -> Option<&mut Ui> {
        self.slots.get_mut(id)?.ui.as_mut()
    }
}

/// One surface being drawn. Passed to the [`App::on_draw`] callback, with
/// the surface's GL context current.
///
/// Signals read while drawing are tracked: when one changes, this surface is
/// drawn again. Nothing else needs to be wired up.
pub struct Frame<'a> {
    id: SurfaceId,
    gpu: &'a Gpu,
    surface: &'a GpuSurface,
    size: Size,
    scale: f64,
    animate: bool,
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

struct State<D: 'static> {
    shell: Shell,
    data: D,
    on_event: Option<EventFn<D>>,
    on_draw: Option<DrawFn<D>>,
    per_output: Vec<PerOutput>,
    toggled: Toggled,
    actions: Actions,
    /// For timers the state starts itself (key repeat).
    handle: LoopHandle<'static, State<D>>,
    repeat: KeyRepeat,
}

/// Repeats a held key. Wayland leaves repeating to clients: the compositor
/// only says how fast.
#[derive(Default)]
struct KeyRepeat {
    /// Keys per second and delay before the first repeat (ms), per seat.
    /// A rate of 0 turns repeat off.
    settings: HashMap<SeatId, (i32, i32)>,
    held: Option<HeldKey>,
}

struct HeldKey {
    seat: SeatId,
    surface: SurfaceId,
    key: KeyEvent,
    /// Timestamp for the next repeat, on the compositor's clock.
    time: u32,
    interval_ms: u32,
    timer: RegistrationToken,
}

/// Repeat settings until the compositor sends its own (wl_keyboard v4+
/// always does): 25 keys per second after 600 ms.
const DEFAULT_REPEAT: (i32, i32) = (25, 600);

impl<D: 'static> State<D> {
    /// Sends keys to the focused surface's view and repeats held ones.
    fn handle_keys(&mut self, event: &WaylandEvent) {
        match event {
            WaylandEvent::KeyboardRepeat { seat, rate, delay } => {
                self.repeat.settings.insert(*seat, (*rate, *delay));
            }
            WaylandEvent::Key { seat, surface, key, time } => {
                if let Some(ui) = self.shell.ui_mut(*surface) {
                    ui.key(key);
                }
                let held = self.repeat.held.as_ref();
                match key.state {
                    KeyState::Pressed if key.repeats => {
                        self.start_repeat(*seat, *surface, key, *time)
                    }
                    KeyState::Released
                        if held.is_some_and(|h| h.seat == *seat && h.key.code == key.code) =>
                    {
                        self.stop_repeat();
                    }
                    _ => {}
                }
            }
            WaylandEvent::KeyboardLeave { seat, .. }
                if self.repeat.held.as_ref().is_some_and(|h| h.seat == *seat) =>
            {
                self.stop_repeat();
            }
            _ => {}
        }
    }

    /// Repeats `key` after the seat's delay, at its rate, until released.
    /// Replaces the key repeating before.
    fn start_repeat(&mut self, seat: SeatId, surface: SurfaceId, key: &KeyEvent, time: u32) {
        self.stop_repeat();
        let (rate, delay) = self.repeat.settings.get(&seat).copied().unwrap_or(DEFAULT_REPEAT);
        let (Ok(rate @ 1..), Ok(delay)) = (u32::try_from(rate), u32::try_from(delay)) else {
            return;
        };
        let interval_ms = (1000 / rate).max(1);
        let timer = Timer::from_duration(Duration::from_millis(delay.into()));
        let interval = Duration::from_millis(interval_ms.into());
        let inserted = self.handle.insert_source(timer, move |_, _, state| {
            if state.repeat_key() {
                TimeoutAction::ToDuration(interval)
            } else {
                TimeoutAction::Drop
            }
        });
        match inserted {
            Ok(timer) => {
                let key = KeyEvent { state: KeyState::Repeated, ..key.clone() };
                let time = time.wrapping_add(delay);
                self.repeat.held = Some(HeldKey { seat, surface, key, time, interval_ms, timer });
            }
            Err(error) => tracing::warn!(%error, "cannot start key repeat"),
        }
    }

    fn stop_repeat(&mut self) {
        if let Some(held) = self.repeat.held.take() {
            self.handle.remove(held.timer);
        }
    }

    /// One repeat of the held key: to the view, then to `on_event`. Returns
    /// false (and forgets the key) if its surface is gone.
    fn repeat_key(&mut self) -> bool {
        let Some(held) = &mut self.repeat.held else { return false };
        if !self.shell.slots.contains_key(held.surface) {
            // The timer drops itself: no `remove` from inside its callback.
            self.repeat.held = None;
            return false;
        }
        let event = WaylandEvent::Key {
            seat: held.seat,
            surface: held.surface,
            key: held.key.clone(),
            time: held.time,
        };
        held.time = held.time.wrapping_add(held.interval_ms);
        batch(|| {
            if let WaylandEvent::Key { surface, key, .. } = &event
                && let Some(ui) = self.shell.ui_mut(*surface)
            {
                ui.key(key);
            }
            if let Some(on_event) = &mut self.on_event
                && let Err(e) = on_event(&mut self.shell, &mut self.data, event)
            {
                tracing::error!(error = %e, "event callback failed");
            }
        });
        true
    }
}

impl<D: 'static> State<D> {
    /// Keeps one surface per output for each [`App::per_output`] set.
    fn handle_per_output(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        let Self { shell, per_output, .. } = self;
        // Every set sees the event, even if an earlier one failed.
        let mut first_error = None;
        for set in per_output {
            if let Err(error) = set.handle(shell, event) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// A [`App::surface_when`] surface the compositor closed (its output
    /// went away, for one): destroyed, and its signal set to false so the
    /// shell's state says so. Setting it to true again opens a new one.
    fn handle_toggled_close(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        let WaylandEvent::SurfaceCloseRequested { id } = event else { return Ok(()) };
        let Some(entry) = self.toggled.entries.iter_mut().find(|e| e.surface == Some(*id)) else {
            return Ok(());
        };
        entry.surface = None;
        if entry.open.is_alive() {
            entry.open.set(false);
        }
        self.shell.destroy_surface(*id)
    }

    /// Creates the [`App::surface_when`] surfaces whose signal turned true
    /// and destroys those whose signal turned false. Runs between loop
    /// iterations, outside any handler, so a view can close its own surface.
    fn sync_toggled(&mut self) {
        if !self.toggled.changed.replace(false) {
            return;
        }
        let mut failed = Vec::new();
        for entry in &mut self.toggled.entries {
            // A disposed signal counts as closed.
            let open = entry.open.is_alive() && entry.open.get_untracked();
            match (open, entry.surface) {
                (true, None) => match entry.create(&mut self.shell) {
                    Ok(id) => entry.surface = Some(id),
                    Err(error) => {
                        tracing::error!(%error, "cannot open surface");
                        failed.push(entry.open);
                    }
                },
                (false, Some(id)) => {
                    entry.surface = None;
                    if let Err(error) = self.shell.destroy_surface(id) {
                        tracing::error!(?id, %error, "cannot close surface");
                    }
                }
                _ => {}
            }
        }
        // What could not open is reported closed. Syncing again finds
        // nothing to do.
        batch(|| failed.iter().for_each(|open| open.set(false)));
    }

    fn handle_wayland(&mut self) -> Result<(), shellous_wayland::WaylandError> {
        self.shell.wayland.read_and_dispatch()?;
        // Effects triggered by the handlers run once, after all events.
        batch(|| {
            while let Some(event) = self.shell.wayland.next_event() {
                if let Err(e) = self.shell.preprocess(&event) {
                    tracing::error!(error = %e, "handling surface event failed");
                }
                self.handle_keys(&event);
                if let Err(e) = self.handle_per_output(&event) {
                    tracing::error!(error = %e, "managing per-output surfaces failed");
                }
                self.actions.handle_event(&event);
                if let Err(e) = self.handle_toggled_close(&event) {
                    tracing::error!(error = %e, "closing surface failed");
                }
                if let Some(on_event) = &mut self.on_event
                    && let Err(e) = on_event(&mut self.shell, &mut self.data, event)
                {
                    tracing::error!(error = %e, "event callback failed");
                }
            }
        });
        Ok(())
    }

    /// Runs after every loop iteration: draws each dirty surface that is not
    /// waiting for a frame callback.
    fn render(&mut self) {
        self.sync_toggled();
        let Shell { slots, gpu, wayland, redraws, .. } = &mut self.shell;
        for id in redraws.borrow_mut().drain(..) {
            if let Some(slot) = slots.get_mut(id) {
                slot.dirty = true;
            }
        }

        for (id, slot) in slots.iter_mut() {
            let Some(surface) = wayland.surface(id) else { continue };
            if !slot.dirty || surface.frame_pending() {
                continue;
            }
            let Some(gpu_surface) = &slot.gpu else { continue };
            slot.dirty = false;

            let mut frame = Frame {
                id,
                gpu,
                surface: gpu_surface,
                size: surface.size(),
                scale: surface.preferred_scale(),
                animate: false,
            };
            let result = (|| -> Result<(), BoxError> {
                gpu.make_current(gpu_surface)?;
                let (size, scale) = (frame.size, frame.scale);
                let Slot { ui, damage, history, observer, opaque, .. } = slot;
                // `on_draw` paints over the whole buffer, so with it the view
                // must be drawn in full every time.
                let custom = self.on_draw.is_some();

                let mut changed = paint_view(
                    ui.as_mut(),
                    gpu,
                    gpu_surface,
                    (size, scale),
                    custom,
                    damage,
                    history,
                )?;

                if let Some(on_draw) = &mut self.on_draw {
                    // What `on_draw` reads is tracked: a change redraws. A
                    // failure is logged and the frame still presented, so
                    // the view's changes and the frame pacing are not lost.
                    if let Err(error) = observer.track(|| on_draw(&mut frame, &mut self.data)) {
                        tracing::error!(?id, %error, "on_draw failed");
                    }
                    changed = Changed::Everything;
                }

                if let Some(ui) = ui {
                    sync_regions(wayland, id, ui, opaque, size, custom)?;
                }

                // Running animations in the view, or `Frame::animate` from
                // `on_draw`, keep frames coming; nothing else does.
                let view_animating = ui.as_ref().is_some_and(Ui::is_animating);
                slot.animating = frame.animate || view_animating;
                // Only animations need the next frame. A static surface asks
                // for nothing, so the compositor never wakes us.
                if slot.animating {
                    wayland.request_frame(id)?;
                }
                // Presenting commits, sending the frame request too.
                match changed {
                    Changed::Regions => gpu.present_with_damage(gpu_surface, &slot.damage)?,
                    Changed::Everything => gpu.present(gpu_surface)?,
                    // A frame an animation moved by less than a pixel. A bare
                    // commit would not make the compositor repaint, so the frame
                    // callback the animation waits for would never come.
                    // Present the (drawn) buffer with a 1px damage instead.
                    Changed::Nothing if slot.animating => {
                        gpu.present_with_damage(gpu_surface, &[Rect::new(0, 0, 1, 1)])?;
                    }
                    Changed::Nothing => {}
                }

                // Layout may have moved nodes under a still pointer. Outside
                // any tracking: hover handlers write signals.
                if let Some(ui) = &mut slot.ui {
                    batch(|| ui.refresh_hover());
                    tracing::trace!(?id, stats = ?ui.stats(), "frame");
                }
                Ok(())
            })();
            if let Err(e) = result {
                tracing::error!(?id, error = %e, "drawing surface failed");
            }
        }

        self.free_dropped_images();

        // Handlers run while drawing (hover refresh, scrolling into view,
        // `on_visible`) may have changed a view after its frame was drawn,
        // or opened or closed a surface: come back for that without waiting
        // for the next event.
        if self.toggled.changed.get() || !self.shell.redraws.borrow().is_empty() {
            self.shell.signal.wakeup();
        }
    }

    /// Frees the GPU textures of images dropped since the last draw. Draws
    /// do this too, but a closed popup's images may be the last change for
    /// a long time: nothing else would draw.
    fn free_dropped_images(&self) {
        if !shellous_image::upload::has_freed() {
            return;
        }
        let Shell { slots, gpu, .. } = &self.shell;
        // The context is shared: any surface can make it current.
        let Some(surface) = slots.values().find_map(|slot| slot.gpu.as_ref()) else { return };
        if let Err(error) = gpu.free_dropped_images(surface) {
            tracing::warn!(%error, "freeing image textures failed");
        }
    }
}

/// Paints the mounted view, or clears a surface with nothing mounted, and
/// reports what changed. `custom`: `on_draw` paints over the view, so it is
/// drawn in full every frame. Partial damage is copied to `damage`.
///
/// Only what changed since the back buffer was last presented is repainted
/// (`EGL_EXT_buffer_age`), using the damage of recent frames in `history`.
///
/// The view keeps itself up to date through its own bindings: painting it
/// is not tracked.
fn paint_view(
    ui: Option<&mut Ui>,
    gpu: &Gpu,
    surface: &GpuSurface,
    (size, scale): (Size, f64),
    custom: bool,
    damage: &mut Vec<Rect>,
    history: &mut DamageHistory,
) -> Result<Changed, GfxError> {
    let everything = Rect::from_size(surface.size());
    let Some(ui) = ui else {
        // Nothing mounted: map the surface with a clear buffer.
        gpu.clear(surface, Rgba::TRANSPARENT)?;
        history.record(Some(everything), everything, true, false);
        return Ok(Changed::Everything);
    };
    let animating = ui.is_animating();
    ui.paint(size, scale, |quads, view_damage, atlas| {
        let changed = changed_rect(view_damage, everything);
        let region =
            history.region(changed, everything, custom, animating, || gpu.buffer_age(surface))?;
        match region {
            Some(region) => {
                let partial = region != everything;
                if partial {
                    gpu.set_scissor(surface, Some(region))?;
                }
                gpu.clear(surface, Rgba::TRANSPARENT)?;
                gpu.draw_quads(surface, quads, atlas)?;
                if partial {
                    gpu.set_scissor(surface, None)?;
                }
            }
            // Nothing to draw here, but the shared atlas texture still
            // needs the new glyphs.
            None if atlas.is_some() => gpu.draw_quads(surface, &[], atlas)?,
            None => {}
        }
        // Only frames that are presented swap buffers.
        history.record(changed, everything, custom, animating);
        Ok(match view_damage {
            Damage::None => Changed::Nothing,
            Damage::Full => Changed::Everything,
            Damage::Partial(rects) => {
                damage.clear();
                damage.extend_from_slice(rects);
                Changed::Regions
            }
        })
    })
}

/// Tells the compositor where the view is opaque (it may skip what is
/// behind) and where it takes input (clicks on transparent parts go through
/// to what is below). Sends only what changed. With `on_draw` (`custom`),
/// which may paint anywhere, nothing is opaque and everything takes input.
fn sync_regions(
    wayland: &Wayland,
    id: SurfaceId,
    ui: &mut Ui,
    opaque: &mut Option<(bool, Size)>,
    size: Size,
    custom: bool,
) -> Result<(), WaylandError> {
    let state = (ui.is_opaque() && !custom, size);
    if *opaque != Some(state) {
        let full = [Rect::from_size(size)];
        wayland.set_opaque_region(id, state.0.then_some(&full[..]))?;
        *opaque = Some(state);
    }
    if !custom && let Some(rects) = ui.input_region_changed() {
        wayland.set_input_region(id, Some(rects))?;
    }
    Ok(())
}

/// A running shell: owns the event loop, the Wayland connection, the GPU and
/// your state `D`.
///
/// Each loop iteration: sources update state (signal writes are batched, so
/// effects run once), then dirty surfaces are drawn. Surfaces are dirty after
/// a configure or scale change, after [`Shell::request_redraw`], when a
/// signal the last draw read changed, or on the frame after
/// [`Frame::animate`].
pub struct App<D: 'static = ()> {
    event_loop: EventLoop<'static, State<D>>,
    /// Handles of started services, by service type.
    services: RefCell<HashMap<TypeId, Box<dyn Any>>>,
    state: State<D>,
}

impl App {
    /// Connects to the compositor and sets up the GPU.
    ///
    /// For shells that keep their state in signals, which is the normal case.
    /// Call this before starting other threads (see [`App::with_data`]).
    pub fn new() -> Result<Self, Error> {
        Self::with_data(())
    }
}

impl<D: 'static> App<D> {
    /// Like [`App::new`], but also owns `data`, which [`App::on_event`],
    /// [`App::on_draw`] and [`App::insert_source`] callbacks receive as `&mut D`,
    /// and which [`App::run`] returns.
    ///
    /// Use it for state that should not be reactive: GL handles, large or
    /// fast-changing buffers. Changes to it are not tracked, so call
    /// [`Shell::request_redraw`] yourself.
    ///
    /// Call this before starting other threads: on hybrid-GPU systems it
    /// selects the EGL vendor through an environment variable.
    pub fn with_data(data: D) -> Result<Self, Error> {
        let event_loop = EventLoop::try_new()?;
        // Background tasks deliver their results through this loop.
        crate::task::install(&event_loop.handle())?;
        let wayland = Wayland::connect()?;
        let options = GpuOptions { main_device: wayland.main_device(), ..GpuOptions::default() };
        // SAFETY: `Shell` drops `gpu` before `wayland`. The caller is told to
        // run this before spawning threads.
        let gpu = unsafe { Gpu::with_options(&wayland, options) }?;

        event_loop
            .handle()
            .insert_source(wayland.event_source(), |(), _, state: &mut State<D>| {
                state.handle_wayland()
            })
            .map_err(|e| e.error)?;

        let shell = Shell {
            slots: SecondaryMap::new(),
            gpu,
            wayland,
            redraws: Rc::default(),
            signal: event_loop.get_signal(),
        };
        let state = State {
            shell,
            data,
            on_event: None,
            on_draw: None,
            per_output: Vec::new(),
            toggled: Toggled::default(),
            actions: Actions::new(),
            handle: event_loop.handle(),
            repeat: KeyRepeat::default(),
        };
        Ok(Self { event_loop, services: RefCell::default(), state })
    }

    /// Called for every Wayland event, after the shell handled its part
    /// (GPU buffer sizing, frame pacing). Errors are logged.
    pub fn on_event(
        mut self,
        f: impl FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError> + 'static,
    ) -> Self {
        self.state.on_event = Some(Box::new(f));
        self
    }

    /// Gives every output its own layer surface showing `view`.
    ///
    /// When an output appears, a surface is created from `config` (its
    /// output is set for you) and `view` is mounted with the output's info
    /// as a signal, which follows mode or scale changes. When the output
    /// goes away, or the compositor closes the surface, both are destroyed.
    ///
    /// Call it once per kind of surface: a bar and a wallpaper on every
    /// output are two calls.
    ///
    /// ```no_run
    /// # use shellous::{App, Layer, LayerAnchor, LayerConfig, Rgba, Size, rect};
    /// App::new()?
    ///     .per_output(
    ///         |_| LayerConfig::builder("bar").layer(Layer::Top).anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP).size(Size::new(0, 32)),
    ///         |_output| rect().background(Rgba::hex(0x1e1e2eff)),
    ///     )
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn per_output<V: View>(
        mut self,
        config: impl Fn(&OutputInfo) -> LayerConfigBuilder + 'static,
        view: impl Fn(ReadSignal<OutputInfo>) -> V + 'static,
    ) -> Self {
        let view = Rc::new(view);
        let mount: MountFn = Box::new(move |shell, id, info| {
            let view = Rc::clone(&view);
            shell.mount(id, move || view(info))
        });
        self.state.per_output.push(PerOutput {
            config: Box::new(config),
            mount,
            surfaces: HashMap::new(),
        });
        self
    }

    /// A surface that exists while `open` is true: launchers, popups,
    /// switchers, menus.
    ///
    /// When `open` turns true, a surface is created from `config` and `view`
    /// is built on it. When it turns false, the view is disposed (its
    /// signals, effects and background tasks with it) and the surface and
    /// its GPU buffer are destroyed, so a closed popup costs no memory.
    /// Anything that should outlive a close, like a selection, belongs in
    /// signals created outside `view`.
    ///
    /// Anything can open or close it by writing `open`: a click or key
    /// handler (the view can close its own surface), a timer, a service. The
    /// change takes effect after the current handler returns. If the
    /// compositor closes the surface, `open` is set to false.
    ///
    /// `config` runs on every open, so it can pick the output then. A layer
    /// surface without an output goes where the compositor puts new
    /// surfaces, normally the focused output. Use
    /// [`KeyboardInteractivity::Exclusive`](crate::KeyboardInteractivity::Exclusive)
    /// for a popup that takes the keyboard while open: focus returns to the
    /// previous window when it closes.
    ///
    /// ```no_run
    /// # use shellous::{App, KeyboardInteractivity, Keysym, Layer, LayerConfig, Rgba, rect, signal};
    /// let open = signal(false);
    /// App::new()?
    ///     .surface_when(
    ///         open,
    ///         || LayerConfig::builder("popup").layer(Layer::Overlay).keyboard_interactivity(KeyboardInteractivity::Exclusive),
    ///         move || {
    ///             rect().size(400, 300).background(Rgba::hex(0x1e1e2eff)).on_key(move |key| {
    ///                 let close = key.is_down() && key.keysym == Keysym::Escape;
    ///                 if close {
    ///                     open.set(false);
    ///                 }
    ///                 close
    ///             })
    ///         },
    ///     )
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn surface_when<C: IntoSurfaceConfig, V: View>(
        mut self,
        open: Signal<bool>,
        config: impl Fn() -> C + 'static,
        view: impl Fn() -> V + 'static,
    ) -> Self {
        let view = Rc::new(view);
        let mount: MountViewFn = Box::new(move |shell, id| {
            let view = Rc::clone(&view);
            shell.mount(id, move || view())
        });
        let changed = Rc::clone(&self.state.toggled.changed);
        // Called now and on every change: the first sync sees the initial
        // value. Lives as long as `open`.
        open.subscribe(move |_| changed.set(true));
        self.state.toggled.entries.push(ToggledSurface {
            open,
            config: Box::new(move || config().into_surface_config()),
            mount,
            surface: None,
        });
        self
    }

    /// Offers an action the user can bind a key to in their compositor's
    /// config: `f` runs when it is triggered, with the arguments given.
    ///
    /// The shell never watches global input and picks no key. Actions are
    /// reached two ways:
    ///
    /// - On every compositor, through the `shellous` command (crate
    ///   `shellous-ipc`): `shellous msg wallpapers` runs `wallpapers` in each
    ///   running shell that offers it (`-i <app-id>` picks one shell), and
    ///   `shellous msg volume up` passes `["up"]`. Bind a key to run it:
    ///   ```text
    ///   Hyprland   hl.bind("SUPER + W", hl.dsp.exec_cmd("shellous msg wallpapers"))
    ///   Sway       bindsym $mod+w exec shellous msg wallpapers
    ///   niri       Mod+W { spawn "shellous" "msg" "wallpapers"; }
    ///   ```
    ///
    ///   `shellous list` shows the running shells and their actions.
    /// - Where the compositor has global shortcuts (Hyprland, with the
    ///   `hyprland` feature), each action is also one, `<app-id>:<action>`,
    ///   described by `description`. No process is started per press:
    ///   ```text
    ///   Hyprland   hl.bind("SUPER + W", hl.dsp.global("wallpaper:wallpapers"))
    ///   ```
    ///   Pressing runs `f` with no arguments; releasing does nothing.
    ///
    /// Names are 1-64 of `A-Z a-z 0-9 . _ -`, starting with a letter or
    /// digit. Signal writes in `f` are batched, and opening or closing a
    /// [`surface_when`](App::surface_when) surface from it works as from a
    /// handler.
    ///
    /// # Panics
    /// If `name` is not a valid name, or was already added.
    ///
    /// ```no_run
    /// # use shellous::{App, signal};
    /// let launcher = signal(false);
    /// App::new()?
    ///     .action("launcher", "Open or close the launcher", move |_| launcher.toggle())
    ///     .run()?;
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn action(
        mut self,
        name: &str,
        description: &str,
        f: impl FnMut(&[String]) + 'static,
    ) -> Self {
        self.state.actions.add(name, description, Box::new(f));
        self
    }

    /// Names this shell for [actions](App::action): `shellous msg -i <app-id>`
    /// and Hyprland's `<app-id>:<action>`. Defaults to the executable's name.
    ///
    /// Two running shells cannot share an app id: the second one logs a
    /// warning and offers no actions.
    ///
    /// # Panics
    /// If `app_id` is not a valid name (see [`App::action`]).
    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.state.actions.set_app_id(app_id.into());
        self
    }

    /// Draws one surface. Called only when the surface is dirty. Errors are
    /// logged and the frame is presented as drawn.
    pub fn on_draw(
        mut self,
        f: impl FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError> + 'static,
    ) -> Self {
        self.state.on_draw = Some(Box::new(f));
        self
    }

    /// Adds a calloop source (timer, channel, fd, service socket). Signal
    /// writes in `callback` are batched.
    pub fn insert_source<S, F>(
        &self,
        source: S,
        mut callback: F,
    ) -> Result<RegistrationToken, Error>
    where
        S: EventSource + 'static,
        F: FnMut(S::Event, &mut S::Metadata, &mut Shell, &mut D) -> S::Ret + 'static,
    {
        self.event_loop
            .handle()
            .insert_source(source, move |event, meta, state: &mut State<D>| {
                batch(|| callback(event, meta, &mut state.shell, &mut state.data))
            })
            .map_err(|e| Error::Loop(e.error))
    }

    /// Starts a service and returns its handle: signals that stay live while
    /// the app runs, plus the service's requests.
    ///
    /// The service reads its current state now, so views built afterwards
    /// show real values on the first frame, and adds its event sources to
    /// the loop. Each service type starts once: later calls return the same
    /// handle and ignore the new value's settings.
    ///
    /// ```no_run
    /// # use shellous::{App, BatteryService, CompositorService, text};
    /// let app = App::new()?;
    /// let wm = app.service(CompositorService)?;
    /// let battery = app.service(BatteryService::default())?;
    /// let title = move || wm.active_window().with(|w| w.as_ref().map(|w| w.title.clone()).unwrap_or_default());
    /// let _label = text(title);
    /// let _level = text(move || format!("{}%", battery.percent().get()));
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn service<S: Service>(&self, service: S) -> Result<S::Handle, Error> {
        let id = TypeId::of::<S>();
        let started = self.services.borrow().get(&id).and_then(|h| h.downcast_ref().cloned());
        if let Some(handle) = started {
            return Ok(handle);
        }
        let handle = service
            .start(&self.event_loop.handle())
            .map_err(|e| Error::Service { name: S::NAME, source: Box::new(e) })?;
        self.services.borrow_mut().insert(id, Box::new(handle.clone()));
        Ok(handle)
    }

    pub fn shell(&mut self) -> &mut Shell {
        &mut self.state.shell
    }

    pub fn data(&mut self) -> &mut D {
        &mut self.state.data
    }

    /// Runs until [`Shell::stop`]. Blocks while there is nothing to do: no
    /// timeout, no polling.
    pub fn run(mut self) -> Result<D, Error> {
        let State { actions, shell, .. } = &mut self.state;
        actions.start(&self.event_loop.handle(), &mut shell.wayland);
        tracing::info!("entering event loop");
        self.event_loop.run(None, &mut self.state, State::render)?;
        tracing::info!("event loop stopped");
        Ok(self.state.data)
    }
}
