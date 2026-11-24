//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more output.
//!
//! Hovering a bar fades its color. `hovered` is a signal: the draw callback
//! reads it, so changing it redraws the bar with no extra wiring. The fade
//! asks for frames only while it runs; after that the process sleeps until
//! the next event.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use shellous::{
    App,
    Layer,
    LayerAnchor,
    LayerConfig,
    OutputId,
    Rect,
    Rgba,
    Signal,
    Size,
    SurfaceId,
    WaylandEvent,
    signal,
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
    hovered: Signal<bool>,
    color: Rgba,
    last_frame: Option<Instant>,
}

impl Bar {
    /// Moves `color` toward `target`. Returns true while still fading.
    fn step(&mut self, target: Rgba) -> bool {
        let now = Instant::now();
        let dt = self.last_frame.map_or(Duration::ZERO, |t| (now - t).min(MAX_STEP));
        self.color = self.color.lerp(target, 1.0 - (-FADE_RATE * dt.as_secs_f32()).exp());

        let (c, g) = (self.color, target);
        let distance = (c.r - g.r).abs().max((c.g - g.g).abs()).max((c.b - g.b).abs()).max((c.a - g.a).abs());
        let done = distance < FADE_EPSILON;
        if done {
            self.color = target;
        }
        self.last_frame = (!done).then_some(now);
        !done
    }
}

fn main() -> Result<(), shellous::Error> {
    shellous::logging::init();

    App::new(HashMap::<SurfaceId, Bar>::new())?
        .on_event(|shell, bars, event| {
            match event {
                WaylandEvent::OutputAdded { id, info } => {
                    tracing::info!(%id, name = ?info.name, "output added, creating bar");
                    let config = LayerConfig::builder("shellous-bar")
                        .layer(Layer::Top)
                        .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                        .size(Size::new(0, BAR_HEIGHT))
                        .exclusive_zone(BAR_HEIGHT as i32)
                        .output(Some(id))
                        .build()?;
                    let surface = shell.create_surface(config)?;
                    bars.insert(surface, Bar { output: id, hovered: signal(false), color: BASE, last_frame: None });
                }
                WaylandEvent::OutputRemoved { id } => {
                    let gone: Vec<_> = bars.iter().filter(|(_, b)| b.output == id).map(|(s, _)| *s).collect();
                    for surface in gone {
                        bars.remove(&surface);
                        shell.destroy_surface(surface)?;
                    }
                }
                // The bar is fully opaque: the compositor can skip what is behind it.
                WaylandEvent::SurfaceConfigured { id, size } => {
                    shell.wayland().set_opaque_region(id, Some(&[Rect::from_size(size)]))?;
                }
                WaylandEvent::PointerEnter { surface, .. } | WaylandEvent::PointerLeave { surface, .. } => {
                    if let Some(bar) = bars.get(&surface) {
                        bar.hovered.set(matches!(event, WaylandEvent::PointerEnter { .. }));
                    }
                }
                WaylandEvent::SurfaceCloseRequested { id } => {
                    bars.remove(&id);
                    shell.destroy_surface(id)?;
                    if bars.is_empty() {
                        shell.stop();
                    }
                }
                _ => {}
            }
            Ok(())
        })
        .on_draw(|frame, bars| {
            let Some(bar) = bars.get_mut(&frame.id()) else { return Ok(()) };
            let target = if bar.hovered.get() { HOVER } else { BASE };
            if bar.step(target) {
                frame.animate();
            }
            Ok(frame.clear(bar.color)?)
        })
        .run()?;
    Ok(())
}
