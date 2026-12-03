//! The shell runner: event loop + Wayland + GPU + reactive redraws.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use calloop::{EventLoop, EventSource, LoopSignal, RegistrationToken};
use shellous_gfx::{GfxError, Gpu, GpuOptions, GpuSurface, gl};
use shellous_reactive::{Observer, ReadSignal, Signal, batch, signal};
use shellous_service::Service;
use shellous_ui::{Damage, Ui, View};
use shellous_wayland::{
    LayerConfigBuilder, OutputId, OutputInfo, Rect, Rgba, Size, SurfaceConfig, SurfaceId, Wayland, WaylandEvent,
};
use slotmap::SecondaryMap;

use crate::error::{BoxError, Error};

type EventFn<D> = Box<dyn FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError>>;
type DrawFn<D> = Box<dyn FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError>>;
type MountFn = Box<dyn Fn(&mut Shell, SurfaceId, ReadSignal<OutputInfo>) -> Result<(), Error>>;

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
    /// Opaque region last sent: whether the view was opaque, at what size.
    opaque: Option<(bool, Size)>,
}

/// Surfaces created by [`App::per_output`].
struct PerOutput {
    config: Box<dyn Fn(&OutputInfo) -> LayerConfigBuilder>,
    mount: MountFn,
    surfaces: HashMap<OutputId, (SurfaceId, Signal<OutputInfo>)>,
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
        self.slots.insert(id, Slot {
            gpu: None,
            observer,
            dirty: false,
            animating: false,
            ui: None,
            damage: Vec::new(),
            opaque: None,
        });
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
        if let Some(slot) = self.slots.get_mut(id) {
            if slot.ui.take().is_some()
                && let Err(error) = self.wayland.set_input_region(id, None)
            {
                tracing::warn!(?id, %error, "resetting input region failed");
            }
            slot.dirty = true;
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
            WaylandEvent::SurfaceConfigured { id, .. } | WaylandEvent::SurfaceScaleChanged { id, .. } => {
                self.sync_buffer(id)?;
            }
            WaylandEvent::SurfaceFrameReady { id, .. } => {
                if let Some(slot) = self.slots.get_mut(id) {
                    slot.dirty |= slot.animating;
                }
            }
            // Pointer input goes to the mounted view. Handlers write signals;
            // the batch around event handling applies them once.
            WaylandEvent::PointerEnter { surface, x, y, .. } | WaylandEvent::PointerMotion { surface, x, y, .. } => {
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

struct State<D> {
    shell: Shell,
    data: D,
    on_event: Option<EventFn<D>>,
    on_draw: Option<DrawFn<D>>,
    per_output: Option<PerOutput>,
}

impl<D> State<D> {
    /// Keeps one surface per output for [`App::per_output`].
    fn handle_per_output(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        let Self { shell, per_output: Some(po), .. } = self else { return Ok(()) };
        let closed = match event {
            WaylandEvent::OutputAdded { id, info } => {
                let config = (po.config)(info).output(Some(*id)).build()?;
                let surface = shell.create_surface(config)?;
                // Not owned by any scope: disposed when the output goes.
                let info_signal = signal(info.clone());
                (po.mount)(shell, surface, info_signal.read_only())?;
                po.surfaces.insert(*id, (surface, info_signal));
                None
            }
            WaylandEvent::OutputChanged { id, info } => {
                if let Some((_, info_signal)) = po.surfaces.get(id) {
                    info_signal.set_if_changed(info.clone());
                }
                None
            }
            WaylandEvent::OutputRemoved { id } => Some(*id),
            WaylandEvent::SurfaceCloseRequested { id } => {
                po.surfaces.iter().find(|(_, (surface, _))| surface == id).map(|(output, _)| *output)
            }
            _ => None,
        };
        if let Some((surface, info_signal)) = closed.and_then(|output| po.surfaces.remove(&output)) {
            shell.destroy_surface(surface)?;
            info_signal.dispose();
        }
        Ok(())
    }

    fn handle_wayland(&mut self) -> Result<(), shellous_wayland::WaylandError> {
        self.shell.wayland.read_and_dispatch()?;
        // Effects triggered by the handlers run once, after all events.
        batch(|| {
            while let Some(event) = self.shell.wayland.next_event() {
                if let Err(e) = self.shell.preprocess(&event) {
                    tracing::error!(error = %e, "handling surface event failed");
                }
                if let Err(e) = self.handle_per_output(&event) {
                    tracing::error!(error = %e, "managing per-output surfaces failed");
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
                let Slot { ui, damage, observer, opaque, .. } = slot;
                // `on_draw` paints over the whole buffer, so with it the view
                // must be drawn in full every time.
                let custom = self.on_draw.is_some();
                // While animating, every frame is drawn, even one where nothing
                // moved by a whole pixel: it is presented below so the
                // compositor keeps sending frame callbacks.
                let animating = ui.as_ref().is_some_and(Ui::is_animating);

                // The view keeps itself up to date through its own bindings:
                // painting it is not tracked.
                let mut changed = match ui {
                    Some(ui) => ui.paint(size, scale, |quads, view_damage, atlas| -> Result<Changed, GfxError> {
                        if custom || animating || view_damage != Damage::None {
                            gpu.clear(gpu_surface, Rgba::TRANSPARENT)?;
                            gpu.draw_quads(gpu_surface, quads, atlas)?;
                        } else if atlas.is_some() {
                            // Nothing to draw here, but the shared atlas
                            // texture still needs the new glyphs.
                            gpu.draw_quads(gpu_surface, &[], atlas)?;
                        }
                        Ok(match view_damage {
                            Damage::None => Changed::Nothing,
                            Damage::Full => Changed::Everything,
                            Damage::Partial(rects) => {
                                damage.clear();
                                damage.extend_from_slice(rects);
                                Changed::Regions
                            }
                        })
                    })?,
                    None => {
                        // Nothing mounted: map the surface with a clear buffer.
                        gpu.clear(gpu_surface, Rgba::TRANSPARENT)?;
                        Changed::Everything
                    }
                };

                if let Some(on_draw) = &mut self.on_draw {
                    // What `on_draw` reads is tracked: a change redraws.
                    observer.track(|| on_draw(&mut frame, &mut self.data))?;
                    changed = Changed::Everything;
                }

                // The compositor may skip what is behind an opaque view.
                if let Some(ui) = ui {
                    let state = (ui.is_opaque() && !custom, size);
                    if *opaque != Some(state) {
                        let full = [Rect::from_size(size)];
                        wayland.set_opaque_region(id, state.0.then_some(&full[..]))?;
                        *opaque = Some(state);
                    }
                    // Clicks on what the view leaves transparent go through
                    // to what is below. `on_draw` may paint anywhere, so with
                    // it the whole surface keeps taking input.
                    if !custom && let Some(rects) = ui.input_region_changed() {
                        wayland.set_input_region(id, Some(rects))?;
                    }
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
    }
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
    services: HashMap<TypeId, Box<dyn Any>>,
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
        let wayland = Wayland::connect()?;
        let options = GpuOptions { main_device: wayland.main_device(), ..GpuOptions::default() };
        // SAFETY: `Shell` drops `gpu` before `wayland`. The caller is told to
        // run this before spawning threads.
        let gpu = unsafe { Gpu::with_options(&wayland, options) }?;

        event_loop
            .handle()
            .insert_source(wayland.event_source(), |(), _, state: &mut State<D>| state.handle_wayland())
            .map_err(|e| e.error)?;

        let shell = Shell {
            slots: SecondaryMap::new(),
            gpu,
            wayland,
            redraws: Rc::default(),
            signal: event_loop.get_signal(),
        };
        let state = State { shell, data, on_event: None, on_draw: None, per_output: None };
        Ok(Self { event_loop, services: HashMap::new(), state })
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
    /// ```no_run
    /// # use shellous::{App, Layer, LayerAnchor, LayerConfig, Rgba, Size, rect};
    /// App::new(())?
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
        self.state.per_output = Some(PerOutput { config: Box::new(config), mount, surfaces: HashMap::new() });
        self
    }

    /// Draws one surface. Called only when the surface is dirty. Errors are
    /// logged and the frame is presented as drawn.
    pub fn on_draw(mut self, f: impl FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError> + 'static) -> Self {
        self.state.on_draw = Some(Box::new(f));
        self
    }

    /// Adds a calloop source (timer, channel, fd, service socket). Signal
    /// writes in `callback` are batched.
    pub fn insert_source<S, F>(&self, source: S, mut callback: F) -> Result<RegistrationToken, Error>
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
    /// let mut app = App::new(())?;
    /// let wm = app.service(CompositorService)?;
    /// let battery = app.service(BatteryService::default())?;
    /// let title = move || wm.active_window().with(|w| w.as_ref().map(|w| w.title.clone()).unwrap_or_default());
    /// let _label = text(title);
    /// let _level = text(move || format!("{}%", battery.percent().get()));
    /// # Ok::<(), shellous::Error>(())
    /// ```
    pub fn service<S: Service>(&mut self, service: S) -> Result<S::Handle, Error> {
        let id = TypeId::of::<S>();
        if let Some(handle) = self.services.get(&id).and_then(|h| h.downcast_ref::<S::Handle>()) {
            return Ok(handle.clone());
        }
        let handle = service
            .start(&self.event_loop.handle())
            .map_err(|e| Error::Service { name: S::NAME, source: Box::new(e) })?;
        self.services.insert(id, Box::new(handle.clone()));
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
        tracing::info!("entering event loop");
        self.event_loop.run(None, &mut self.state, State::render)?;
        tracing::info!("event loop stopped");
        Ok(self.state.data)
    }
}
