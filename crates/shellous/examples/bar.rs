//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more
//! output, and `SHELLOUS_FONT=/path/to/font.ttf` to pick the font.
//!
//! - Workspace pills show their number; clicking one makes it active (wider,
//!   accent colored). Pill 3 carries a badge, overlaid with a stack.
//! - A clock shows `HH:MM`. A timer fires on each minute boundary and sets
//!   a signal, so only the clock's text is laid out and redrawn.
//! - Hovering the dot on the right recolors it.
//!
//! Each change updates only the props that read the changed signal, and
//! only the changed pixels are sent to the compositor. With nothing
//! happening, the process sleeps.

use std::collections::HashMap;
use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{Local, Timelike};
use shellous::calloop::timer::{TimeoutAction, Timer};
use shellous::{
    Align, App, Element, Font, Layer, LayerAnchor, LayerConfig, OutputId, Rect, Rgba, Signal, Size, SurfaceId,
    View, WaylandEvent, memo, rect, row, set_default_font, signal, spacer, stack, text,
};

const BAR_HEIGHT: u32 = 32;
const BASE: Rgba = Rgba::hex(0x1e1e2eff);
const SURFACE: Rgba = Rgba::hex(0x45475aff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const ACCENT: Rgba = Rgba::hex(0x89b4faff);
const RED: Rgba = Rgba::hex(0xf38ba8ff);
const WORKSPACES: usize = 5;

/// Font files tried when `SHELLOUS_FONT` is unset.
const FONT_CANDIDATES: &[&str] = &[
    "/run/current-system/sw/share/X11/fonts/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
];

fn load_font() -> Result<Font, Box<dyn Error>> {
    let path = match std::env::var_os("SHELLOUS_FONT") {
        Some(path) => PathBuf::from(path),
        None => FONT_CANDIDATES
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
            .ok_or("no font found: set SHELLOUS_FONT to a .ttf/.otf file")?,
    };
    tracing::info!(path = %path.display(), "loading font");
    Ok(Font::from_path(&path)?)
}

/// The bar's view. Signals created here belong to the mounted view and are
/// disposed with it; `clock` is shared by all bars.
fn bar(clock: Signal<String>) -> impl View {
    let active = signal(0usize);
    let dot_hovered = signal(false);

    row()
        .padding_x(6)
        .gap(6)
        .align(Align::Center)
        .background(BASE)
        .child(row().gap(4).align(Align::Center).children((0..WORKSPACES).map(move |i| workspace(i, active))))
        .child(spacer())
        .child(text(clock).font_size(13).color(TEXT))
        .child(
            rect()
                .width(20)
                .height(20)
                .radius(6)
                .background(move || if dot_hovered.get() { ACCENT } else { SURFACE })
                .on_hover(move |h| dot_hovered.set(h)),
        )
}

fn workspace(index: usize, active: Signal<usize>) -> Element {
    // Only the pills whose active state flips update when `active` changes.
    let is_active = memo(move || active.get() == index);
    let pill = stack()
        .align(Align::Center)
        .height(20)
        .width(move || if is_active.get() { 36 } else { 20 })
        .radius(8)
        .background(move || if is_active.get() { ACCENT } else { SURFACE })
        .on_click(move || active.set(index))
        .child(
            text(format!("{}", index + 1))
                .font_size(11)
                .color(move || if is_active.get() { BASE } else { TEXT }),
        );

    if index != 2 {
        return pill;
    }
    // A badge in the pill's bottom-right corner, drawn on top of it.
    stack().align(Align::End).child(pill).child(rect().width(6).height(6).radius(3).background(RED))
}

/// `HH:MM` now, and the time until the next minute starts.
fn clock_now() -> (String, Duration) {
    let now = Local::now();
    let into_minute = Duration::new(u64::from(now.second()), now.nanosecond() % 1_000_000_000);
    let until_next = Duration::from_secs(60).saturating_sub(into_minute);
    (now.format("%H:%M").to_string(), until_next)
}

fn main() -> Result<(), Box<dyn Error>> {
    shellous::logging::init();
    set_default_font(load_font()?);

    let (now, until_next) = clock_now();
    let clock = signal(now);

    let app = App::new(HashMap::<SurfaceId, OutputId>::new())?.on_event(move |shell, bars, event| {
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
                shell.mount(surface, move || bar(clock))?;
                bars.insert(surface, id);
            }
            WaylandEvent::OutputRemoved { id } => {
                let gone: Vec<_> = bars.iter().filter(|(_, o)| **o == id).map(|(s, _)| *s).collect();
                for surface in gone {
                    bars.remove(&surface);
                    shell.destroy_surface(surface)?;
                }
            }
            // The bar is fully opaque: the compositor can skip what is behind it.
            WaylandEvent::SurfaceConfigured { id, size } => {
                shell.wayland().set_opaque_region(id, Some(&[Rect::from_size(size)]))?;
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
    });

    // Wakes once a minute, on the minute: no polling.
    app.insert_source(Timer::from_duration(until_next), move |_, _, _, _| {
        let (now, until_next) = clock_now();
        tracing::debug!(time = %now, "clock tick");
        clock.set(now);
        TimeoutAction::ToDuration(until_next)
    })?;

    app.run()?;
    Ok(())
}
