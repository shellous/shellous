//! Example: a wallpaper switcher. Shows a wallpaper from `~/wallpapers` on
//! every monitor, and a picker with a thumbnail grid to change it.
//!
//! Run with `cargo run --example wallpaper`, then bind a key to its
//! `wallpapers` action in your compositor's config (this shell picks no key
//! and never watches global input):
//!
//! ```text
//! Hyprland   hl.bind("SUPER + W", hl.dsp.global("wallpaper:wallpapers"))
//! any        bind the key to run `shellous msg wallpapers`
//! ```
//!
//! The key opens the picker on the focused monitor; it has the keyboard
//! while open:
//! - arrows or h/j/k/l move the selection, Home/End (g/G) jump to the ends;
//! - Enter applies the selected wallpaper and closes, a click applies the
//!   one clicked; Escape (or q, or the key again) closes;
//! - the wheel or touchpad scrolls the grid.
//!
//! Scripts can switch without the picker: `shellous msg wallpapers next`
//! (or `prev`). The choice is kept in `$XDG_STATE_HOME/shellous/wallpaper`.
//!
//! Memory: each monitor decodes its wallpaper at its own resolution, so a
//! 4K file on a 1080p screen costs 8 MB, not 33 MB, and nothing stays in RAM
//! once it is uploaded. The picker exists only while open (`surface_when`),
//! and it decodes only the thumbnails on screen or near it (`on_visible`),
//! at the size they are shown; scrolled far away, they are freed. Decoding
//! runs on worker threads (`resource`), so nothing waits for it.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use shellous::{
    Align, Animate, App, Fit, Font, Image, KeyEvent, KeyboardInteractivity, Keysym, Layer,
    LayerAnchor, LayerConfig, OutputInfo, ReadSignal, Rgba, Signal, Size, View, Visible, column,
    fill, image, memo, rect, resource, row, set_default_font, show, signal, spacer, text, zstack,
};

static FONT: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/assets/VioletSans-Regular.otf"));

const BASE: Rgba = Rgba::hex(0x1e1e2ef2);
const SURFACE: Rgba = Rgba::hex(0x313244ff);
const OVERLAY: Rgba = Rgba::hex(0x6c7086ff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const SUBTEXT: Rgba = Rgba::hex(0xa6adc8ff);
const ACCENT: Rgba = Rgba::hex(0x89b4faff);
const GREEN: Rgba = Rgba::hex(0xa6e3a1ff);

/// The grid: columns, and one cell's size in logical pixels (16:9).
const COLUMNS: usize = 5;
const CELL: (f32, f32) = (224.0, 126.0);
const GAP: f32 = 12.0;
const PADDING: f32 = 16.0;
/// Visible rows (and a bit): sets the panel's height.
const ROWS_SHOWN: f32 = 3.5;

/// Files in `~/wallpapers` that look like images, sorted by name. Read on
/// every open, so new files show up.
fn wallpapers() -> Vec<PathBuf> {
    let dir = std::env::home_dir().unwrap_or_default().join("wallpapers");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .inspect_err(|error| tracing::warn!(?dir, %error, "no wallpapers"))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            let ext =
                path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
            matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp")
        })
        .collect();
    files.sort();
    files
}

/// Where the chosen wallpaper is remembered.
fn state_file() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".local/state"));
    base.join("shellous/wallpaper")
}

/// The remembered wallpaper if it still exists, else the first one.
fn initial_wallpaper() -> Option<PathBuf> {
    let saved = std::fs::read_to_string(state_file()).ok().map(|s| PathBuf::from(s.trim()));
    saved.filter(|p| p.is_file()).or_else(|| wallpapers().into_iter().next())
}

/// Shows `path` everywhere and remembers it.
fn apply(current: Signal<Option<PathBuf>>, path: &Path) {
    tracing::info!(?path, "wallpaper chosen");
    current.set(Some(path.to_owned()));
    let file = state_file();
    let saved = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&file, path.as_os_str().as_encoded_bytes()));
    if let Err(error) = saved {
        tracing::warn!(?file, %error, "cannot remember the wallpaper");
    }
}

/// Applies the wallpaper `by` places after the current one, wrapping.
fn step(current: Signal<Option<PathBuf>>, by: isize) {
    let files = wallpapers();
    if files.is_empty() {
        return;
    }
    let at = current.with_untracked(|c| c.as_ref().and_then(|c| files.iter().position(|f| f == c)));
    let next = at.map_or(0, |i| (i as isize + by).rem_euclid(files.len() as isize) as usize);
    apply(current, &files[next]);
}

/// One monitor's wallpaper: the current file, decoded to cover the monitor
/// on a worker thread. The previous one stays up until the next is ready.
fn wallpaper(_output: ReadSignal<OutputInfo>, current: Signal<Option<PathBuf>>) -> impl View {
    // The surface's size in buffer pixels, as reported once it is laid out:
    // scale and rotation (a portrait monitor) included.
    let size = signal(None::<Size>);
    let job = move || Some((current.get()?, size.get()?));
    let picture = resource(job, |job| {
        let (path, size) = job?;
        let start = Instant::now();
        Image::open_scaled(&path, size, Fit::Cover)
            .inspect(|image| tracing::info!(?path, size = ?image.size(), took = ?start.elapsed(), "decoded"))
            .inspect_err(|error| tracing::warn!(?path, %error, "cannot decode"))
            .ok()
    });
    // Black until the first image is ready; also makes the surface opaque.
    image(move || picture.get().flatten())
        .background(Rgba::BLACK)
        .on_visible(move |v: Visible| size.set(Some(v.size)))
}

/// The picker panel: a header with the selection's name and a scrolling
/// grid of thumbnails. Built on every open, disposed on close.
fn picker(current: Signal<Option<PathBuf>>, open: Signal<bool>) -> impl View {
    let files: Rc<[PathBuf]> = wallpapers().into();
    let count = files.len();
    // Starts on the current wallpaper.
    let start =
        current.with_untracked(|c| c.as_ref().and_then(|c| files.iter().position(|f| f == c)));
    let selected = signal(start.unwrap_or(0));
    let offset = signal(0.0f32);

    let name = {
        let files = Rc::clone(&files);
        move || {
            files
                .get(selected.get())
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        }
    };
    let position = move || {
        if count == 0 {
            "no wallpapers".to_owned()
        } else {
            format!("{} / {count}", selected.get() + 1)
        }
    };

    let keys = {
        let files = Rc::clone(&files);
        move |key: &KeyEvent| {
            if !key.is_down() {
                return false;
            }
            let last = count.saturating_sub(1);
            let moved = |by: isize| {
                selected.update(|i| *i = (*i as isize + by).clamp(0, last as isize) as usize)
            };
            match key.keysym {
                Keysym::Left | Keysym::h => moved(-1),
                Keysym::Right | Keysym::l => moved(1),
                Keysym::Up | Keysym::k => moved(-(COLUMNS as isize)),
                Keysym::Down | Keysym::j => moved(COLUMNS as isize),
                Keysym::Home | Keysym::g => selected.set(0),
                Keysym::End | Keysym::G => selected.set(last),
                Keysym::Return | Keysym::KP_Enter => {
                    if let Some(path) = files.get(selected.get_untracked()) {
                        apply(current, path);
                    }
                    open.set(false);
                }
                Keysym::Escape | Keysym::q => open.set(false),
                _ => return false,
            }
            true
        }
    };

    let rows = files.chunks(COLUMNS).enumerate().map(|(r, chunk)| {
        let cells: Vec<_> = chunk
            .iter()
            .enumerate()
            .map(|(c, path)| cell(path.clone(), r * COLUMNS + c, selected, current, open))
            .collect();
        row().gap(GAP).children(cells)
    });
    let rows: Vec<_> = rows.collect();

    column()
        .padding(PADDING)
        .gap(GAP)
        .background(BASE)
        .radius(16)
        .on_key(keys)
        .child(
            row()
                .align(Align::Center)
                .gap(12)
                .child(text("Wallpapers").font_size(15).color(TEXT))
                .child(spacer())
                .child(text(move || name().unwrap_or_default()).font_size(13).color(SUBTEXT))
                .child(text(position).font_size(13).color(OVERLAY)),
        )
        .child(column().height(fill()).gap(GAP).scroll_y(offset).children(rows))
}

/// One thumbnail: decoded (on a worker, at the size it is shown) while it
/// is on screen or near it, freed once scrolled far away; outlined when
/// selected or hovered, with a dot on the wallpaper in use. A click applies
/// it.
fn cell(
    path: PathBuf,
    index: usize,
    selected: Signal<usize>,
    current: Signal<Option<PathBuf>>,
    open: Signal<bool>,
) -> impl View {
    // The buffer-pixel size to decode at, while near the visible rows.
    let wanted = signal(None::<Size>);
    let thumb = {
        let path = path.clone();
        resource(
            move || wanted.get().map(|size| (path.clone(), size)),
            |job| {
                let (path, size) = job?;
                Image::open_scaled(&path, size, Fit::Cover)
                    .inspect_err(|error| tracing::warn!(?path, %error, "cannot decode thumbnail"))
                    .ok()
            },
        )
    };
    let hovered = signal(false);
    let is_selected = memo(move || selected.get() == index);
    let in_use = {
        let path = path.clone();
        memo(move || current.with(|c| c.as_ref() == Some(&path)))
    };
    let outline = move || match (is_selected.get(), hovered.get()) {
        (true, _) => 3.0,
        (false, true) => 2.0,
        _ => 0.0,
    };
    let outline_color = move || if is_selected.get() { ACCENT } else { OVERLAY };

    zstack()
        .size(CELL.0, CELL.1)
        .align(Align::Start)
        .on_hover(move |h| hovered.set(h))
        .on_visible(move |v: Visible| wanted.set(v.near.then_some(v.size)))
        .on_click(move || {
            apply(current, &path);
            open.set(false);
        })
        .scroll_into_view(is_selected)
        .child(
            image(move || thumb.get().flatten())
                .size(CELL.0, CELL.1)
                .radius(10)
                // Shown while the thumbnail decodes.
                .background(SURFACE)
                .border(outline.tween(120), outline_color.tween(120)),
        )
        .child(show(in_use, || {
            rect()
                .size(10, 10)
                .radius(5)
                .background(GREEN)
                .border(2, BASE)
                .translate_x(CELL.0 - 18.0)
                .translate_y(8)
        }))
}

fn main() -> Result<(), Box<dyn Error>> {
    shellous::logging::init();
    set_default_font(Font::from_static(FONT)?);
    let current = signal(initial_wallpaper());
    let picker_open = signal(false);

    // The panel fits the grid exactly: columns and gaps across, the header
    // and `ROWS_SHOWN` rows down.
    let width = COLUMNS as f32 * CELL.0 + (COLUMNS - 1) as f32 * GAP + 2.0 * PADDING;
    let height = 2.0 * PADDING + 20.0 + GAP + ROWS_SHOWN * (CELL.1 + GAP);
    let panel = Size::new(width as u32, height as u32);

    App::new()?
        .per_output(
            |_| {
                LayerConfig::builder("shellous-wallpaper")
                    .layer(Layer::Background)
                    .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::VERTICAL)
                    // Behind the whole screen, bars included.
                    .exclusive_zone(-1)
                    // Display only.
                    .keyboard_interactivity(KeyboardInteractivity::None)
            },
            move |output| wallpaper(output, current),
        )
        .surface_when(
            picker_open,
            move || {
                // No anchor: centred. No output: the focused one.
                LayerConfig::builder("shellous-wallpaper-picker")
                    .layer(Layer::Overlay)
                    .size(panel)
                    .keyboard_interactivity(KeyboardInteractivity::Exclusive)
            },
            move || picker(current, picker_open),
        )
        .action("wallpapers", "Open or close the wallpaper picker", move |args| {
            match args.first().map(String::as_str) {
                Some("next") => step(current, 1),
                Some("prev") => step(current, -1),
                _ => picker_open.update(|open| *open = !*open),
            }
        })
        .run()?;
    Ok(())
}
