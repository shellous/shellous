//! Example shell: one bar per monitor.
//!
//! Run with `cargo run --example bar`. Set `SHELLOUS_LOG=debug` for more
//! output. The font (Violet Sans) is embedded at compile time.
//!
//! - **Workspaces** (Hyprland): one pill per workspace on this bar's
//!   monitor, live. Clicking a pill switches to it. The active pill springs
//!   wider and cross-fades to the accent color; a red dot marks workspaces
//!   with a fullscreen window. The list is a keyed `each`, so when a
//!   workspace appears or goes away the other pills keep their nodes and
//!   animation state.
//! - **Title** of the focused window, on the right.
//! - **Clock** showing `HH:MM`, in the centre. A timer fires on each minute
//!   boundary and sets a signal, so only the clock's text is laid out and
//!   redrawn.
//! - **Battery** on the right: a gauge and the charge, from the battery
//!   service (sysfs and kernel uevents). Hidden without a battery.
//!
//! Values say themselves how they animate (`.spring()`, `.animate(...)`).
//! Each change updates only the props bound to it, and only the changed
//! pixels are sent to the compositor. With nothing happening, the process
//! sleeps: compositor events, kernel power-supply events, the minute timer,
//! the battery recheck (once a minute) and pointer input are the only
//! wakeups.

use std::error::Error;
use std::time::Duration;

use chrono::{Local, Timelike};
use shellous::calloop::timer::{TimeoutAction, Timer};
use shellous::{
    Align, Animate, App, Battery, BatteryService, BatteryStatus, Compositor, CompositorService,
    Corner, Corners, Element, Font, Justify, Layer, LayerAnchor, LayerConfig, Memo, OutputInfo,
    ReadSignal, Rgba, Signal, Size, View, Workspace, WorkspaceId, animated, column, each, fillet,
    fit, keyed, look, memo, motion, pct, rect, row, set_default_font, show, signal, text, zstack,
};

const BAR_HEIGHT: u32 = 32;
/// Panel corner radius, and the size of the fillets joining panels to the
/// screen edge.
const R: f32 = 14.0;
/// Longer window titles are cut.
const TITLE_CHARS: usize = 80;
const BASE: Rgba = Rgba::hex(0x1e1e2eff);
const SURFACE: Rgba = Rgba::hex(0x45475aff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const SUBTEXT: Rgba = Rgba::hex(0xa6adc8ff);
const ACCENT: Rgba = Rgba::hex(0x89b4faff);
const RED: Rgba = Rgba::hex(0xf38ba8ff);
const GREEN: Rgba = Rgba::hex(0xa6e3a1ff);

/// The bar's font, built into the binary: no file lookup at startup, and the
/// font is exactly the one picked here. A small font with only the scripts
/// the bar shows keeps memory low (Violet Sans Regular is 43 KB).
static FONT: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/assets/VioletSans-Regular.otf"));

/// One bar. Signals and memos created here belong to this bar and are
/// disposed with it; `clock`, `wm` and `power` are shared by all bars.
///
/// The surface itself is transparent: three dark panels hang from the
/// screen's top edge (left, centre, right), each with round bottom corners
/// and fillets curving its sides into the top edge. The surface is `R`
/// taller than the space it reserves, for the fillets rounding the screen's
/// top corners.
fn bar(
    output: ReadSignal<OutputInfo>,
    clock: Signal<String>,
    wm: Option<Compositor>,
    power: Option<Battery>,
) -> impl View {
    let output = output.with_untracked(|o| o.name.clone().unwrap_or_default());

    zstack()
        .align(Align::Start)
        .child(
            // Flush with the screen's top-left corner: its right side curves
            // into the top edge, and a fillet below rounds the screen corner.
            column()
                .align(Align::Start)
                .child(
                    row()
                        .align(Align::Start)
                        .child(
                            panel(Corners::bottom_right(R))
                                .children(wm.map(|wm| workspaces(wm, output))),
                        )
                        .child(fillet(Corner::TopLeft, R).background(BASE)),
                )
                .child(fillet(Corner::TopLeft, R).background(BASE)),
        )
        .child(
            // Centered panel in the top middle of the screen
            row()
                .align(Align::Start)
                .align_self((Align::Center, Align::Start))
                .child(fillet(Corner::TopRight, R).background(BASE))
                .child(
                    panel(Corners::bottom(R))
                        .padding((16, 0))
                        .child(text(clock).font_size(13).color(TEXT)),
                )
                .child(fillet(Corner::TopLeft, R).background(BASE)),
        )
        .child(
            // Does the same as the left panel but is flush with the right edge.
            column()
                .align(Align::End)
                .align_self((Align::End, Align::Start))
                .child(
                    row()
                        .align(Align::Start)
                        .child(fillet(Corner::TopRight, R).background(BASE))
                        .child(
                            // Glides when the window title changes length,
                            // growing leftward: while narrower than the new
                            // title, the title is cut on the left.
                            panel(Corners::bottom_left(R))
                                .width(fit().animate(motion::NORMAL))
                                .justify(Justify::End)
                                .clip()
                                .children(wm.map(title))
                                .children(power.map(battery)),
                        ),
                )
                .child(fillet(Corner::TopRight, R).background(BASE)),
        )
}

/// A dark panel as tall as the bar, its children in a centered row.
fn panel(radius: Corners) -> Element {
    row()
        .height(BAR_HEIGHT)
        .padding((10, 0))
        .gap(8)
        .align(Align::Center)
        .background(BASE)
        .radius(radius)
}

/// The battery: a small gauge and the charge in percent, green while
/// charging, red when low on battery. Nothing on machines without one.
fn battery(battery: Battery) -> impl View {
    let (percent, status) = (battery.percent(), battery.status());
    // Only crossing a threshold or a status change recolors.
    let color = memo(move || match status.get() {
        BatteryStatus::Charging | BatteryStatus::Full => GREEN,
        _ if percent.get() <= 15 => RED,
        _ => TEXT,
    });
    let gauge =
        move || {
            let color = animated(move || color.get(), motion::NORMAL);
            row()
                .gap(1)
                .align(Align::Center)
                .child(
                    row().size(22, 12).padding(2).radius(3).border(1.5, color).child(
                        rect().width(move || pct(percent.get())).radius(1).background(color),
                    ),
                )
                // The terminal nub.
                .child(rect().size(2, 5).radius(1).background(color))
        };
    show(battery.present(), move || {
        row()
            .gap(6)
            .align(Align::Center)
            .child(gauge())
            .child(text(move || format!("{}%", percent.get())).font_size(12).color(SUBTEXT))
    })
}

/// The workspaces on `output`, as pills.
fn workspaces(wm: Compositor, output: String) -> impl View {
    let active = wm.active_workspace_on(output.clone());
    let all = wm.workspaces();
    // Recomputed only when the compositor's list changes (rarely).
    let here = memo(move || {
        all.with(|ws| {
            ws.iter()
                .filter(|w| w.monitor.as_deref() == Some(output.as_str()))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    row().gap(4).align(Align::Center).child(each(here, |w| w.id, move |w| workspace(w, active, wm)))
}

fn workspace(
    ws: ReadSignal<Workspace>,
    active: Memo<Option<WorkspaceId>>,
    wm: Compositor,
) -> impl View {
    let id = ws.with_untracked(|w| w.id);
    // Only the pills whose active state flips update when `active` changes.
    let is_active = memo(move || active.get() == Some(id));
    let pill =
        zstack()
            .align(Align::Center)
            .height(20)
            .width((move || if is_active.get() { 36 } else { 20 }).spring())
            .radius(8)
            .background(
                (move || if is_active.get() { ACCENT } else { SURFACE }).animate(motion::NORMAL),
            )
            .on_click(move || wm.focus_workspace(id))
            .child(text(move || ws.with(|w| w.name.clone())).font_size(11).color(
                (move || if is_active.get() { BASE } else { TEXT }).animate(motion::NORMAL),
            ));

    // A red dot in the pill's corner while the workspace has a fullscreen
    // window, drawn on top of it.
    let fullscreen = memo(move || ws.with(|w| w.fullscreen));
    zstack()
        .align(Align::End)
        .child(pill)
        .child(show(fullscreen, || rect().size(6, 6).radius(3).background(RED)))
}

/// The focused window's title. A new title cross-fades with the old one
/// while the panel glides to its width; no window, no title (and no gap).
fn title(wm: Compositor) -> impl View {
    let window = wm.active_window();
    let title = memo(move || {
        window.with(|w| w.as_ref().map(|w| shorten(&w.title)).filter(|t| !t.is_empty()))
    });
    keyed(title, |title| {
        text(title)
            .font_size(12)
            .color(SUBTEXT)
            .enter(look().opacity(0.0), motion::SLOW)
            .exit(look().opacity(0.0), motion::FAST)
    })
}

/// `title`, cut to `TITLE_CHARS` so the bar's layout stays put.
fn shorten(title: &str) -> String {
    if title.chars().count() <= TITLE_CHARS {
        return title.to_owned();
    }
    let cut: String = title.chars().take(TITLE_CHARS - 1).collect();
    format!("{cut}…")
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
    set_default_font(Font::from_static(FONT)?);

    let (now, until_next) = clock_now();
    let clock = signal(now);

    let mut app = App::new()?;
    // Workspaces and the window title need the compositor service; without
    // it the bar shows the clock and battery only.
    let wm = app
        .service(CompositorService)
        .inspect_err(|error| tracing::warn!(%error, "no compositor"))
        .ok();
    let power = app
        .service(BatteryService::default())
        .inspect_err(|error| tracing::warn!(%error, "no battery"))
        .ok();

    let app = app.per_output(
        |output| {
            tracing::info!(name = ?output.name, "creating bar");
            LayerConfig::builder("shellous-bar")
                .layer(Layer::Top)
                .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
                // Taller than the space it reserves: the fillets rounding the
                // screen corners hang below. Clicks there still reach the
                // windows: the input region covers only what the bar paints.
                .size(Size::new(0, BAR_HEIGHT + R as u32))
                .exclusive_zone(BAR_HEIGHT as i32)
        },
        move |output| bar(output, clock, wm, power),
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
