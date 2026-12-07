//! Example: a clipboard history. Records what is copied (text and images)
//! and shows it in a popup to copy something again.
//!
//! Run with `cargo run --example clipboard`, then bind a key to its
//! `clipboard` action in your compositor's config (this shell picks no key
//! and never watches global input):
//!
//! ```text
//! Hyprland   hl.bind("SUPER + V", hl.dsp.global("clipboard:clipboard"))
//! any        bind the key to run `shellous msg clipboard`
//! ```
//!
//! The key opens the popup on the focused monitor; it has the keyboard
//! while open:
//! - arrows or j/k move the selection, Home/End (g/G) jump to the ends;
//! - Enter copies the selected entry and closes, a click copies the one
//!   clicked; paste it as usual (Ctrl+V);
//! - Delete (or x) forgets the selected entry;
//! - Escape (or q, or the key again) closes.
//!
//! `shellous msg clipboard clear` forgets everything.
//!
//! The history is kept in memory only, and password managers' copies are
//! never recorded. The popup exists only while open (`surface_when`); image
//! entries are decoded on a worker (`resource`), at the size they are shown,
//! only while near the visible rows.

use std::error::Error;
use std::sync::Arc;

use shellous::prelude::*;
use shellous::{Clipboard, ClipboardContent, ClipboardEntry, ClipboardService};

static FONT: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/assets/VioletSans-Regular.otf"));

const BASE: Rgba = Rgba::hex(0x1e1e2ef2);
const SURFACE: Rgba = Rgba::hex(0x313244ff);
const HIGHLIGHT: Rgba = Rgba::hex(0x45475aff);
const OVERLAY: Rgba = Rgba::hex(0x6c7086ff);
const TEXT: Rgba = Rgba::hex(0xcdd6f4ff);
const SUBTEXT: Rgba = Rgba::hex(0xa6adc8ff);
const ACCENT: Rgba = Rgba::hex(0x89b4faff);

const PANEL: Size = Size::new(560, 460);
const PADDING: f32 = 16.0;
const GAP: f32 = 6.0;
/// Rows: one line of text, or an image thumbnail (16:9).
const TEXT_ROW: f32 = 38.0;
const THUMB: (f32, f32) = (160.0, 90.0);
/// Characters of text a row shows at most.
const PREVIEW: usize = 90;

/// The popup: a header with the count, the entries (newest first) and a
/// line of key hints. Built on every open, disposed on close.
fn popup(clipboard: Clipboard, open: Signal<bool>) -> impl View {
    let history = clipboard.history();
    let selected = signal(0usize);
    let count = memo(move || history.with(Vec::len));
    // Entries can go (Delete, or the limit): keep the selection on one.
    effect(move || {
        let last = count.get().saturating_sub(1);
        if selected.get_untracked() > last {
            selected.set(last);
        }
    });
    let selected_entry =
        move || history.with_untracked(|h| h.get(selected.get_untracked()).map(|e| e.id()));

    let keys = move |key: &KeyEvent| {
        if !key.is_down() {
            return false;
        }
        let last = count.get_untracked().saturating_sub(1);
        let moved = |by: isize| {
            selected.update(|i| *i = (*i as isize + by).clamp(0, last as isize) as usize)
        };
        match key.keysym {
            Keysym::Up | Keysym::k => moved(-1),
            Keysym::Down | Keysym::j => moved(1),
            Keysym::Home | Keysym::g => selected.set(0),
            Keysym::End | Keysym::G => selected.set(last),
            Keysym::Return | Keysym::KP_Enter => {
                if let Some(id) = selected_entry() {
                    clipboard.copy(id);
                }
                open.set(false);
            }
            Keysym::Delete | Keysym::x => {
                if let Some(id) = selected_entry() {
                    clipboard.remove(id);
                }
            }
            Keysym::Escape | Keysym::q => open.set(false),
            _ => return false,
        }
        true
    };

    let entries = each(
        history,
        |entry: &ClipboardEntry| entry.id(),
        move |entry| row_view(entry, history, selected, clipboard, open),
    );

    column()
        .padding(PADDING)
        .gap(10)
        .background(BASE)
        .radius(16)
        .on_key(keys)
        .child(
            row()
                .align(Align::Center)
                .child(text("Clipboard").font_size(15).color(TEXT))
                .child(spacer())
                .child(
                    text(move || format!("{} entries", count.get())).font_size(13).color(OVERLAY),
                ),
        )
        .child(show(
            move || count.get() == 0,
            || text("Nothing copied yet").font_size(13).color(SUBTEXT),
        ))
        .child(scroll_y(column().gap(GAP).child(entries)).height(fill()))
        .child(text("Enter copy · Del forget · Esc close").font_size(12).color(OVERLAY))
}

/// One entry: its text on one line, or a thumbnail of the image. Highlighted
/// when selected or hovered; a click copies it.
fn row_view(
    entry: ReadSignal<ClipboardEntry>,
    history: ReadSignal<Vec<ClipboardEntry>>,
    selected: Signal<usize>,
    clipboard: Clipboard,
    open: Signal<bool>,
) -> impl View {
    // An entry's content never changes; only its place does.
    let (id, content) = entry.with_untracked(|e| (e.id(), e.content().clone()));
    let index = memo(move || history.with(|h| h.iter().position(|e| e.id() == id)));
    let is_selected = memo(move || index.get() == Some(selected.get()));
    let hovered = signal(false);
    let background = move || match (is_selected.get(), hovered.get()) {
        (true, _) => HIGHLIGHT,
        (false, true) => SURFACE,
        _ => Rgba::TRANSPARENT,
    };

    let body = match &content {
        ClipboardContent::Text(text_) => {
            text(preview(text_)).font_size(13).color(TEXT).height(TEXT_ROW - 16.0)
        }
        ClipboardContent::Image { bytes, .. } => row()
            .align(Align::Center)
            .gap(12)
            .child(thumbnail(Arc::clone(bytes)))
            .child(text(describe(&content)).font_size(12).color(SUBTEXT)),
    };

    row()
        .padding((12, 8))
        .radius(8)
        .align(Align::Center)
        .clip()
        .background(background.tween(100))
        .border(move || if is_selected.get() { 1.0 } else { 0.0 }, ACCENT)
        .on_hover(move |h| hovered.set(h))
        .on_click(move || {
            clipboard.copy(id);
            open.set(false);
        })
        .scroll_into_view(is_selected)
        .child(body)
}

/// An image entry, decoded on a worker at the size it is shown, while near
/// the visible rows.
fn thumbnail(bytes: Arc<[u8]>) -> impl View {
    let wanted = signal(None::<Size>);
    let picture = resource(
        move || wanted.get(),
        move |size| Image::from_bytes_scaled(&bytes, size?, Fit::Contain).ok(),
    );
    image(move || picture.get().flatten())
        .size(THUMB.0, THUMB.1)
        .fit(Fit::Contain)
        .radius(6)
        .background(SURFACE)
        .on_visible(move |v| {
            wanted.set_if_changed(v.near.then_some(v.size));
        })
}

/// The start of `text` on one line: whitespace runs as one space, cut at
/// `PREVIEW` characters.
fn preview(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.chars().count() > PREVIEW {
            return out.chars().take(PREVIEW).collect::<String>() + "…";
        }
    }
    out
}

/// "PNG · 240 KB"
fn describe(content: &ClipboardContent) -> String {
    let kind = content.mime().trim_start_matches("image/").to_uppercase();
    let kb = content.len().div_ceil(1024);
    if kb < 1024 {
        format!("{kind} · {kb} KB")
    } else {
        format!("{kind} · {:.1} MB", kb as f32 / 1024.0)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    shellous::logging::init();
    set_default_font(Font::from_static(FONT)?);
    let mut app = App::new()?;
    let clipboard = app.service(ClipboardService::default())?;
    let open = signal(false);

    app.surface_when(
        open,
        || {
            // No anchor: centred. No output: the focused one.
            LayerConfig::builder("shellous-clipboard")
                .layer(Layer::Overlay)
                .size(PANEL)
                .keyboard_interactivity(KeyboardInteractivity::Exclusive)
        },
        move || popup(clipboard, open),
    )
    .action("clipboard", "Open or close the clipboard history", move |args| {
        match args.first().map(String::as_str) {
            Some("clear") => clipboard.clear(),
            _ => open.update(|open| *open = !*open),
        }
    })
    .run()?;
    Ok(())
}
