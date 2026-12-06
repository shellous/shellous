//! [`image_file`]: an image view that loads its file in the background.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use shellous_image::{Fit, Image, ImageError};
use shellous_reactive::{IntoProp, Prop, ReadSignal, Signal, effect, memo, signal, untrack};
use shellous_ui::{Element, Visible, image};

use crate::Size;
use crate::task::{CPU, IO, Pool, Priority, Task, spawn_on};

/// An image view showing the file `path` names, read and decoded in the
/// background so nothing waits for it. Style it like any [`image`]: size,
/// [`fit`](Element::fit), radius, border.
///
/// - **Decoded at the size it is shown at** (buffer pixels, so sharp at any
///   scale): enough to cover its box with any fit, and no more. Without a
///   size the view takes the image's own, decoded in full.
/// - **Only while on screen or near it** (see [`Visible`]): scrolled far
///   away, the image is freed, and loaded again when it comes back. Views
///   on screen load before the ones only near.
/// - **I/O and CPU apart:** the file is read on the I/O pool and decoded on
///   the CPU pool (see [`task`](crate::task)), so a slow disk never holds up
///   decoding.
/// - **No flashing:** when `path` changes, the image shown stays up until
///   the next one is ready. `None`, or a file that cannot be read or decoded
///   (logged as a warning), shows nothing.
///
/// `path` is an `Option<PathBuf>`, a signal or memo of one, or a closure:
///
/// ```no_run
/// use std::path::PathBuf;
/// use shellous::{image_file, signal};
///
/// let wallpaper = signal(Some(PathBuf::from("wall.jpg")));
/// let view = image_file(wallpaper).size(320, 180).radius(12);
/// let thumb = image_file(Some(PathBuf::from("a.png"))).size(224, 126);
/// ```
///
/// For the decoded [`Image`] itself (to show elsewhere, or to look at its
/// pixels' size), use [`resource`](crate::resource) with
/// [`Image::open_scaled`].
///
/// # Panics
///
/// Once shown, on a thread with no shellous event loop (see
/// [`spawn_blocking`](crate::spawn_blocking)).
pub fn image_file<M>(path: impl IntoProp<Option<PathBuf>, M>) -> Element {
    let seen = signal(None::<Visible>);
    let picture = load(&IO, &CPU, path.into_prop(), seen.read_only());
    image(picture).on_visible(move |v| {
        seen.set_if_changed(Some(v));
    })
}

/// What the image up now was decoded for.
struct Shown {
    path: PathBuf,
    /// The box size it was decoded to cover.
    target: Size,
    /// Decoded in full: a bigger box would get the same pixels.
    full: bool,
}

/// The image for `path` while `seen` says its view is near, decoded at the
/// view's size: reads on `io`, decodes on `cpu`.
fn load(
    io: &'static Pool,
    cpu: &'static Pool,
    path: Prop<Option<PathBuf>>,
    seen: ReadSignal<Option<Visible>>,
) -> ReadSignal<Option<Image>> {
    let out = signal(None::<Image>);
    // The file, and the box to decode it for, while near. Visibility first:
    // far views do not even clone their path.
    let job = memo(move || {
        let size = seen.get().filter(|v| v.near)?.size;
        Some((path.get()?, size))
    });
    let priority = memo(move || match seen.get() {
        Some(v) if v.on_screen => Priority::Normal,
        _ => Priority::Low,
    });
    let shown: Rc<RefCell<Option<Shown>>> = Rc::default();
    // The step (read, then decode) the latest job is at, to reprioritize.
    let step: Rc<RefCell<Option<Task>>> = Rc::default();

    let latest = Rc::clone(&step);
    effect(move || {
        let Some((path, target)) = job.get() else {
            // Far away (or no file): free the image.
            *shown.borrow_mut() = None;
            out.set_if_changed(None);
            return;
        };
        let up = shown
            .borrow()
            .as_ref()
            .is_some_and(|s| s.path == path && (s.full || s.target == target));
        if up {
            // What is up is as sharp as a new decode would make it (say the
            // view just grew to the size of the image it now shows).
            return;
        }
        // Tasks spawned here, and in `done` callbacks (which run in this
        // effect's scope), are cancelled when the job changes.
        let (shown, step) = (Rc::clone(&shown), Rc::clone(&latest));
        let read = untrack(|| {
            let file = path.clone();
            spawn_on(
                io,
                priority.get(),
                move || std::fs::read(file),
                move |bytes| {
                    let bytes = match bytes {
                        Ok(bytes) => bytes,
                        Err(error) => return failed(&shown, out, &path, &error),
                    };
                    let failed_shown = Rc::clone(&shown);
                    let decoding = spawn_on(
                        cpu,
                        priority.get(),
                        move || decode(&bytes, target),
                        move |image| match image {
                            Ok(image) => {
                                let got = image.size();
                                let full = target.width == 0
                                    || target.height == 0
                                    || got.width < target.width
                                    || got.height < target.height;
                                *shown.borrow_mut() = Some(Shown { path, target, full });
                                out.set(Some(image));
                            }
                            Err(error) => failed(&failed_shown, out, &path, &error),
                        },
                    );
                    *step.borrow_mut() = Some(decoding);
                },
            )
        });
        *latest.borrow_mut() = Some(read);
    });
    effect(move || {
        let priority = priority.get();
        if let Some(task) = step.borrow().as_ref() {
            task.set_priority(priority);
        }
    });
    out.read_only()
}

/// Decodes to cover `target`, or in full for a box with no size yet.
fn decode(bytes: &[u8], target: Size) -> Result<Image, ImageError> {
    if target.width == 0 || target.height == 0 {
        Image::from_bytes(bytes)
    } else {
        Image::from_bytes_scaled(bytes, target, Fit::Cover)
    }
}

/// Shows nothing for a file that could not be loaded.
fn failed(
    shown: &RefCell<Option<Shown>>,
    out: Signal<Option<Image>>,
    path: &Path,
    error: &dyn std::fmt::Display,
) {
    tracing::warn!(?path, %error, "cannot load image");
    *shown.borrow_mut() = None;
    out.set_if_changed(None);
}

#[cfg(test)]
mod tests;
