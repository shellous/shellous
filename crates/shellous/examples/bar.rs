//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more
//! output, and `SHELLOUS_FONT=/path/to/font.ttf` to pick the font.
//!
//! - **Workspaces** (Hyprland): one pill per workspace on this bar's
//!   monitor, live. Clicking a pill switches to it. The active pill springs
//!   wider and cross-fades to the accent color; a red dot marks workspaces
//!   with a fullscreen window. The list is a keyed `each`, so when a
//!   workspace appears or goes away the other pills keep their nodes and
//!   animation state.
//! - **Title** of the focused window, in the middle.
//! - **Clock** showing `HH:MM`. A timer fires on each minute boundary and
//!   sets a signal, so only the clock's text is laid out and redrawn.
//! - **Dot** on the right: hovering recolors it and bounces its corners.
//!
//! Values say themselves how they animate (`.spring()`, `.animate(...)`).
//! Each change updates only the props bound to it, and only the changed
//! pixels are sent to the compositor. With nothing happening, the process
//! sleeps: compositor events, the minute timer and pointer input are the
//! only wakeups.

use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{Local, Timelike};
use shellous::calloop::timer::{TimeoutAction, Timer};
use shellous::{
    Align, Animate, App, Compositor, Font, Layer, LayerAnchor, LayerConfig, Memo, OutputInfo, ReadSignal, Rgba,
    Signal, Size, Spring, View, Workspace, WorkspaceId, container, each, memo, motion, row, set_default_font, show,
    signal, spacer, stack, text,
};

const BAR_HEIGHT: u32 = 32;
/// Longer window titles are cut, so the bar's layout stays put.
const TITLE_CHARS: usize = 80;
const BASE: Rgba = Rgba::hex(0x1e1e2eff);
const SURFACE: Rgba = Rgba::hex(0x45475aff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const SUBTEXT: Rgba = Rgba::hex(0xa6adc8ff);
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

/// One bar. Signals and memos created here belong to this bar and are
/// disposed with it; `clock` and `wm` are shared by all bars.
fn bar(output: ReadSignal<OutputInfo>, clock: Signal<String>, wm: Option<Compositor>) -> impl View {
    let dot_hovered = signal(false);
    let output = output.with_untracked(|o| o.name.clone().unwrap_or_default());

    row()
        .padding((6, 0))
        .gap(6)
        .align(Align::Center)
        .background(BASE)
        .children(wm.map(|wm| workspaces(wm, output)))
        .child(spacer())
        .children(wm.map(title))
        .child(spacer())
        .child(text(clock).font_size(13).color(TEXT))
        .child(
            container()
                .size(20, 20)
                .radius((move || if dot_hovered.get() { 10 } else { 6 }).spring_with(Spring::bouncy()))
                .background((move || if dot_hovered.get() { ACCENT } else { SURFACE }).animate(motion::FAST))
                .on_hover(move |h| dot_hovered.set(h)),
        )
}

/// The workspaces on `output`, as pills.
fn workspaces(wm: Compositor, output: String) -> impl View {
    let active = wm.active_workspace_on(output.clone());
    let all = wm.workspaces();
    // Recomputed only when the compositor's list changes (rarely).
    let here = memo(move || {
        all.with(|ws| ws.iter().filter(|w| w.monitor.as_deref() == Some(output.as_str())).cloned().collect::<Vec<_>>())
    });
    row().gap(4).align(Align::Center).child(each(here, |w| w.id, move |w| workspace(w, active, wm)))
}

fn workspace(ws: ReadSignal<Workspace>, active: Memo<Option<WorkspaceId>>, wm: Compositor) -> impl View {
    let id = ws.with_untracked(|w| w.id);
    // Only the pills whose active state flips update when `active` changes.
    let is_active = memo(move || active.get() == Some(id));
    let pill = stack()
        .align(Align::Center)
        .height(20)
        .width((move || if is_active.get() { 36 } else { 20 }).spring())
        .radius(8)
        .background((move || if is_active.get() { ACCENT } else { SURFACE }).animate(motion::NORMAL))
        .on_click(move || wm.focus_workspace(id))
        .child(
            text(move || ws.with(|w| w.name.clone()))
                .font_size(11)
                .color((move || if is_active.get() { BASE } else { TEXT }).animate(motion::NORMAL)),
        );

    // A red dot in the pill's corner while the workspace has a fullscreen
    // window, drawn on top of it.
    let fullscreen = memo(move || ws.with(|w| w.fullscreen));
    stack()
        .align(Align::End)
        .child(pill)
        .child(show(fullscreen, || container().size(6, 6).radius(3).background(RED)))
}

/// The focused window's title.
fn title(wm: Compositor) -> impl View {
    let window = wm.active_window();
    let title = move || {
        window.with(|w| match w {
            Some(w) if w.title.chars().count() > TITLE_CHARS => {
                let cut: String = w.title.chars().take(TITLE_CHARS - 1).collect();
                format!("{cut}…")
            }
            Some(w) => w.title.clone(),
            None => String::new(),
        })
    };
    text(title).font_size(12).color(SUBTEXT)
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

    let mut app = App::new(())?;
    // Workspaces and the window title need compositor services; without
    // them the bar shows just the clock.
    let wm = app.compositor().inspect_err(|error| tracing::warn!(%error, "no compositor services")).ok();

    let app = app.per_output(
        |output| {
            tracing::info!(name = ?output.name, "creating bar");
            LayerConfig::builder("shellous-bar")
                .layer(Layer::Top)
                .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                .size(Size::new(0, BAR_HEIGHT))
                .exclusive_zone(BAR_HEIGHT as i32)
        },
        move |output| bar(output, clock, wm),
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
