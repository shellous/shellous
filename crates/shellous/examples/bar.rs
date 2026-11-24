//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more output.
//!
//! Hovering the bar fades its color. The fade is driven by frame callbacks:
//! while it runs the bar redraws once per monitor refresh, and once it ends
//! the process sleeps until the next event.

use std::collections::HashMap;
use std::error::Error;
use std::time::{Duration, Instant};

use calloop::{EventLoop, LoopSignal};
use shellous_gfx::{Gpu, GpuSurface};
use shellous_wayland::{
    Layer, LayerAnchor, LayerConfig, OutputId, Rect, Rgba, Size, SurfaceId, Wayland,
    WaylandEvent,
};

const BAR_HEIGHT: u32 = 32;
const BASE: Rgba = Rgba::hex(0x1e1e2eff);
const HOVER: Rgba = Rgba::hex(0x45475aff);
/// Exponential approach rate, per second. Higher is snappier.
const FADE_RATE: f32 = 14.0;
/// Below this per-channel distance the fade snaps to its target and stops.
const FADE_EPSILON: f32 = 1.0 / 512.0;
/// Caps the time step after a stall (e.g. the bar was hidden).
const MAX_STEP: Duration = Duration::from_millis(100);

struct Bar {
    output: OutputId,
    /// Created on the first configure, when the size is known.
    gpu: Option<GpuSurface>,
    color: Rgba,
    target: Rgba,
    dirty: bool,
    last_frame: Option<Instant>,
}

impl Bar {
    fn new(output: OutputId) -> Self {
        Self { output, gpu: None, color: BASE, target: BASE, dirty: false, last_frame: None }
    }

    fn animating(&self) -> bool {
        self.color != self.target
    }

    /// Moves `color` toward `target` by the time since the last frame.
    fn step(&mut self, now: Instant) {
        let dt = self.last_frame.map_or(Duration::ZERO, |t| (now - t).min(MAX_STEP));
        self.last_frame = Some(now);

        let t = 1.0 - (-FADE_RATE * dt.as_secs_f32()).exp();
        self.color = self.color.lerp(self.target, t);

        let c = self.color;
        let g = self.target;
        let distance = (c.r - g.r).abs().max((c.g - g.g).abs()).max((c.b - g.b).abs()).max((c.a - g.a).abs());
        if distance < FADE_EPSILON {
            self.color = self.target;
            self.last_frame = None;
        }
    }
}

// Field order is drop order: GPU surfaces, then the GPU, then the Wayland
// connection they draw on.
struct App {
    bars: HashMap<SurfaceId, Bar>,
    gpu: Gpu,
    wayland: Wayland,
    signal: LoopSignal,
}

impl App {
    fn handle(&mut self, event: WaylandEvent) -> Result<(), Box<dyn Error>> {
        match event {
            WaylandEvent::OutputAdded { id, info } => {
                tracing::info!(%id, name = ?info.name, "output added, creating bar");
                let surface = self.wayland.create_surface(
                    LayerConfig::builder("shellous-bar")
                        .layer(Layer::Top)
                        .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                        .size(Size::new(0, BAR_HEIGHT))
                        .exclusive_zone(BAR_HEIGHT as i32)
                        .output(Some(id))
                        .build()?,
                )?;
                self.bars.insert(surface, Bar::new(id));
            }

            WaylandEvent::OutputRemoved { id } => {
                let gone: Vec<_> = self.bars.iter().filter(|(_, b)| b.output == id).map(|(s, _)| *s).collect();
                for surface in gone {
                    self.destroy_bar(surface)?;
                }
            }

            WaylandEvent::SurfaceConfigured { id, size } => {
                // The bar is fully opaque: the compositor can skip what is behind it.
                self.wayland.set_opaque_region(id, Some(&[Rect::from_size(size)]))?;
                self.sync_buffer(id)?;
            }

            WaylandEvent::SurfaceScaleChanged { id, .. } => self.sync_buffer(id)?,

            WaylandEvent::PointerEnter { surface, .. } => self.set_target(surface, HOVER),
            WaylandEvent::PointerLeave { surface, .. } => self.set_target(surface, BASE),

            WaylandEvent::SurfaceFrameReady { id, .. } => {
                if let Some(bar) = self.bars.get_mut(&id) {
                    bar.dirty |= bar.animating();
                }
            }

            WaylandEvent::SurfaceCloseRequested { id } => {
                self.destroy_bar(id)?;
                if self.bars.is_empty() {
                    self.signal.stop();
                }
            }

            _ => {}
        }
        Ok(())
    }

    /// Creates or resizes the GPU surface to the current buffer size.
    fn sync_buffer(&mut self, id: SurfaceId) -> Result<(), Box<dyn Error>> {
        let (Some(bar), Some(surface)) = (self.bars.get_mut(&id), self.wayland.surface(id)) else {
            return Ok(());
        };
        let size = surface.buffer_size();
        if size.width == 0 || size.height == 0 {
            return Ok(()); // scale arrived before the first configure
        }
        match &mut bar.gpu {
            Some(gpu) => gpu.resize(size)?,
            // SAFETY: the GpuSurface lives in `bars`, which drops before
            // `wayland`, and `destroy_bar` drops it before the wl_surface.
            None => bar.gpu = Some(unsafe { self.gpu.create_surface(surface, size) }?),
        }
        bar.dirty = true;
        Ok(())
    }

    fn set_target(&mut self, id: SurfaceId, color: Rgba) {
        if let Some(bar) = self.bars.get_mut(&id) {
            bar.target = color;
            bar.dirty = true;
        }
    }

    fn destroy_bar(&mut self, id: SurfaceId) -> Result<(), Box<dyn Error>> {
        // Drop the GPU surface before the wl_surface it draws on.
        self.bars.remove(&id);
        self.wayland.destroy_surface(id)?;
        Ok(())
    }

    /// Runs after every loop iteration: draws each dirty bar that is not
    /// waiting for a frame callback.
    fn render(&mut self) {
        let now = Instant::now();
        for (&id, bar) in &mut self.bars {
            let waiting = self.wayland.surface(id).is_none_or(|s| s.frame_pending());
            if !bar.dirty || waiting || bar.gpu.is_none() {
                continue;
            }
            bar.dirty = false;
            bar.step(now);
            let Some(gpu_surface) = &bar.gpu else { continue };

            let result = (|| -> Result<(), Box<dyn Error>> {
                // Only animations need the next frame. A static bar asks for
                // nothing, so the compositor never wakes us.
                if bar.animating() {
                    self.wayland.request_frame(id)?;
                }
                self.gpu.clear(gpu_surface, bar.color)?;
                self.gpu.present(gpu_surface)?; // commits, sending the frame request too
                Ok(())
            })();
            if let Err(e) = result {
                tracing::error!(?id, error = %e, "drawing bar failed");
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    shellous::logging::init();

    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;

    let wayland = Wayland::connect()?;
    // SAFETY: `App` drops `gpu` before `wayland`.
    let gpu = unsafe { Gpu::new(&wayland) }?;

    event_loop
        .handle()
        .insert_source(wayland.event_source(), |(), _, app| {
            app.wayland.read_and_dispatch()?;
            while let Some(event) = app.wayland.next_event() {
                if let Err(e) = app.handle(event) {
                    tracing::error!(error = %e, "handling event failed");
                }
            }
            Ok(())
        })
        .map_err(|e| e.error)?;

    let mut app = App {
        bars: HashMap::new(),
        gpu,
        wayland,
        signal: event_loop.get_signal(),
    };

    // Blocks until there is work. No timeout: an idle shell never wakes up.
    tracing::info!("entering event loop");
    if let Err(e) = event_loop.run(None, &mut app, App::render) {
        tracing::error!(error = %e, "event loop failed");
        return Err(e.into());
    }
    tracing::info!("event loop stopped");
    Ok(())
}
