//! The shell runner: event loop + Wayland + GPU + reactive redraws.

use std::cell::RefCell;
use std::rc::Rc;

use calloop::{EventLoop, EventSource, LoopSignal, RegistrationToken};
use shellous_gfx::{GfxError, Gpu, GpuOptions, GpuSurface, gl};
use shellous_reactive::{Observer, batch};
use shellous_wayland::{Rgba, Size, SurfaceConfig, SurfaceId, Wayland, WaylandEvent};
use shellous_ui::{Damage, Ui, View};
use slotmap::SecondaryMap;

use crate::error::{BoxError, Error};

type EventFn<D> = Box<dyn FnMut(&mut Shell, &mut D, WaylandEvent) -> Result<(), BoxError>>;
type DrawFn<D> = Box<dyn FnMut(&mut Frame<'_>, &mut D) -> Result<(), BoxError>>;

/// Surfaces whose observer saw a change. Filled by observer callbacks
/// (inside reactive flushes), drained before rendering.
type RedrawQueue = Rc<RefCell<Vec<SurfaceId>>>;

/// Render state of one surface.
struct Slot {
    /// Created on the first configure, when the size is known.
    gpu: Option<GpuSurface>,
    /// Tracks what the last draw read; a change queues a redraw.
    observer: Observer,
    dirty: bool,
    /// The last draw asked for another frame.
    animating: bool,
    /// Mounted view, drawn before `on_draw`.
    ui: Option<Ui>,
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
        self.slots.insert(id, Slot { gpu: None, observer, dirty: false, animating: false, ui: None });
        Ok(id)
    }

    /// Shows `view` on surface `id`, replacing any view mounted before.
    ///
    /// The view is built once. After that, a change to a signal one of its
    /// props reads updates that prop and redraws the surface: no rebuild.
    /// Pointer hover and clicks are routed to it. The surface is cleared to
    /// transparent before the view draws, then [`App::on_draw`] (if set)
    /// draws on top.
    pub fn mount(&mut self, id: SurfaceId, view: impl View) -> Result<(), Error> {
        let slot = self.slots.get_mut(id).ok_or(Error::SurfaceNotFound(id))?;
        // The old view's effects are disposed when it drops.
        slot.ui = Some(Ui::new(view));
        slot.dirty = true;
        Ok(())
    }

    /// Removes the view mounted on `id`, if any.
    pub fn unmount(&mut self, id: SurfaceId) {
        if let Some(slot) = self.slots.get_mut(id) {
            slot.ui = None;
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
}

impl<D> State<D> {
    fn handle_wayland(&mut self) -> Result<(), shellous_wayland::WaylandError> {
        self.shell.wayland.read_and_dispatch()?;
        // Effects triggered by the handlers run once, after all events.
        batch(|| {
            while let Some(event) = self.shell.wayland.next_event() {
                if let Err(e) = self.shell.preprocess(&event) {
                    tracing::error!(error = %e, "handling surface event failed");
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
                let (ui, on_draw, data) = (&mut slot.ui, &mut self.on_draw, &mut self.data);

                // Everything read here is tracked: a change redraws the surface.
                let damage = slot.observer.track(|| -> Result<Damage, BoxError> {
                    // `on_draw` paints over the whole buffer, so with it the
                    // view must be drawn in full every time.
                    let custom = on_draw.is_some();
                    let mut damage = match ui {
                        Some(ui) => ui.paint(size, scale, |quads, damage, atlas| -> Result<Damage, GfxError> {
                            if custom || *damage != Damage::None {
                                gpu.clear(gpu_surface, Rgba::TRANSPARENT)?;
                                gpu.draw_quads(gpu_surface, quads, atlas)?;
                            } else if atlas.is_some() {
                                // Nothing to draw here, but the shared atlas
                                // texture still needs the new glyphs.
                                gpu.draw_quads(gpu_surface, &[], atlas)?;
                            }
                            Ok(damage.clone())
                        })?,
                        None => {
                            // Nothing mounted: map the surface with a clear buffer.
                            gpu.clear(gpu_surface, Rgba::TRANSPARENT)?;
                            Damage::Full
                        }
                    };
                    if let Some(on_draw) = on_draw {
                        on_draw(&mut frame, data)?;
                        damage = Damage::Full;
                    }
                    Ok(damage)
                })?;

                slot.animating = frame.animate;
                // Only animations need the next frame. A static surface asks
                // for nothing, so the compositor never wakes us.
                if slot.animating {
                    wayland.request_frame(id)?;
                }
                // Presenting commits, sending the frame request too.
                match &damage {
                    // A prop was set to its current value: nothing to show.
                    Damage::None if !slot.animating => {}
                    Damage::Partial(rects) => gpu.present_with_damage(gpu_surface, rects)?,
                    Damage::None | Damage::Full => gpu.present(gpu_surface)?,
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
pub struct App<D: 'static> {
    event_loop: EventLoop<'static, State<D>>,
    state: State<D>,
}

impl<D: 'static> App<D> {
    /// Connects to the compositor and sets up the GPU it renders with.
    ///
    /// Call this before starting other threads: on hybrid-GPU systems it
    /// selects the EGL vendor through an environment variable.
    pub fn new(data: D) -> Result<Self, Error> {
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
        Ok(Self { event_loop, state: State { shell, data, on_event: None, on_draw: None } })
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
