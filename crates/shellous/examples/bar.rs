//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more output.

use std::collections::HashMap;

use calloop::{EventLoop, LoopSignal};
use shellous_wayland::{
    Layer, LayerAnchor, LayerConfig, OutputId, Size, SurfaceId, Wayland, WaylandError,
    WaylandEvent,
};

struct App {
    wayland: Wayland,
    /// One bar per monitor.
    bars: HashMap<OutputId, SurfaceId>,
    signal: LoopSignal,
}

impl App {
    fn handle(&mut self, event: WaylandEvent) -> Result<(), WaylandError> {
        match event {
            WaylandEvent::OutputAdded { id, info } => {
                tracing::info!(%id, name = ?info.name, "output added, creating bar");
                let bar = self.wayland.create_surface(
                    LayerConfig::builder("shellous-bar")
                        .layer(Layer::Top)
                        .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                        .size(Size::new(0, 32))
                        .exclusive_zone(32)
                        .output(Some(id))
                        .build()?,
                )?;
                self.bars.insert(id, bar);
            }

            WaylandEvent::OutputRemoved { id } => {
                if let Some(bar) = self.bars.remove(&id) {
                    self.wayland.destroy_surface(bar)?;
                }
            }

            WaylandEvent::SurfaceConfigured { id, size } => {
                // Rendering is not wired up yet. The renderer will draw a
                // buffer here, request a frame callback and commit.
                tracing::debug!(?id, ?size, "bar configured, renderer not wired up yet");
            }

            WaylandEvent::SurfaceCloseRequested { id } => {
                self.bars.retain(|_, bar| *bar != id);
                self.wayland.destroy_surface(id)?;
                if self.bars.is_empty() {
                    self.signal.stop();
                }
            }

            _ => {}
        }
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    shellous::logging::init();

    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;

    let wayland = Wayland::connect()?;
    event_loop
        .handle()
        .insert_source(wayland.event_source(), |(), _, app| {
            app.wayland.read_and_dispatch()?;
            while let Some(event) = app.wayland.next_event() {
                app.handle(event)?;
            }
            Ok(())
        })
        .map_err(|e| e.error)?;

    let mut app = App {
        wayland,
        bars: HashMap::new(),
        signal: event_loop.get_signal(),
    };

    // Blocks until there is work. No timeout: an idle shell never wakes up.
    tracing::info!("entering event loop");
    if let Err(e) = event_loop.run(None, &mut app, |_| {}) {
        tracing::error!(error = %e, "event loop failed");
        return Err(e.into());
    }
    tracing::info!("event loop stopped");
    Ok(())
}
