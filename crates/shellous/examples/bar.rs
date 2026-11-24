//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more
//! output, and `SHELLOUS_FONT=/path/to/font.ttf` to pick the font.
//!
//! - Workspace pills show their number; clicking one makes it active. The
//!   active pill springs wider and cross-fades to the accent color. Pill 3
//!   carries a badge, overlaid with a stack.
//! - A clock shows `HH:MM`. A timer fires on each minute boundary and sets a
//!   signal, so only the clock's text is laid out and redrawn.
//! - Hovering the dot on the right recolors it and bounces its corners;
//!   clicking it adds or removes workspace 6 (a keyed `each` list: the other
//!   pills keep their nodes and state).
//!
//! Values say themselves how they animate (`.spring()`, `.animate(...)`).
//! Each change updates only the props bound to it, and only the changed
//! pixels are sent to the compositor. With nothing happening, the process
//! sleeps.

use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{Local, Timelike};
use shellous::calloop::timer::{TimeoutAction, Timer};
use shellous::{
    Align, Animate, App, Element, Font, Layer, LayerAnchor, LayerConfig, ReadSignal, Rgba, Signal, Size, Spring,
    View, container, each, memo, motion, row, set_default_font, signal, spacer, stack, text,
};

const BAR_HEIGHT: u32 = 32;
const BASE: Rgba = Rgba::hex(0x1e1e2eff);
const SURFACE: Rgba = Rgba::hex(0x45475aff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const ACCENT: Rgba = Rgba::hex(0x89b4faff);
const RED: Rgba = Rgba::hex(0xf38ba8ff);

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

/// One bar. Signals created here belong to this bar and are disposed with
/// it; `clock` is shared by all bars.
fn bar(clock: Signal<String>) -> impl View {
    let active = signal(1u32);
    let workspaces = signal((1..=5).collect::<Vec<u32>>());
    let dot_hovered = signal(false);

    row()
        .padding((6, 0))
        .gap(6)
        .align(Align::Center)
        .background(BASE)
        .child(row().gap(4).align(Align::Center).child(each(workspaces, |n| *n, move |n| workspace(n, active))))
        .child(spacer())
        .child(text(clock).font_size(13).color(TEXT))
        .child(
            container()
                .size(20, 20)
                .radius((move || if dot_hovered.get() { 10 } else { 6 }).spring_with(Spring::bouncy()))
                .background((move || if dot_hovered.get() { ACCENT } else { SURFACE }).animate(motion::FAST))
                .on_hover(move |h| dot_hovered.set(h))
                .on_click(move || workspaces.update(|w| if w.len() == 5 { w.push(6) } else { w.truncate(5) })),
        )
}

fn workspace(number: ReadSignal<u32>, active: Signal<u32>) -> Element {
    let n = number.get_untracked();
    // Only the pills whose active state flips update when `active` changes.
    let is_active = memo(move || active.get() == n);
    let pill = stack()
        .align(Align::Center)
        .height(20)
        .width((move || if is_active.get() { 36 } else { 20 }).spring())
        .radius(8)
        .background((move || if is_active.get() { ACCENT } else { SURFACE }).animate(motion::NORMAL))
        .on_click(move || active.set(n))
        .child(
            text(format!("{n}"))
                .font_size(11)
                .color((move || if is_active.get() { BASE } else { TEXT }).animate(motion::NORMAL)),
        );

    if n != 3 {
        return pill;
    }
    // A badge in the pill's bottom-right corner, drawn on top of it.
    stack().align(Align::End).child(pill).child(container().size(6, 6).radius(3).background(RED))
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

    let app = App::new(())?.per_output(
        |output| {
            tracing::info!(name = ?output.name, "creating bar");
            LayerConfig::builder("shellous-bar")
                .layer(Layer::Top)
                .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                .size(Size::new(0, BAR_HEIGHT))
                .exclusive_zone(BAR_HEIGHT as i32)
        },
        move |_output| bar(clock),
    );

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
