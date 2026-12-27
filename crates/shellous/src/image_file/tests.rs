use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use shellous_reactive::{Owner, create_root};
use shellous_ui::Ui;

use super::*;
use crate::task::testing::*;

/// A PNG file of `width` x `height`, removed when dropped.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str, width: u32, height: u32) -> Self {
        let path =
            std::env::temp_dir().join(format!("shellous-test-{}-{name}.png", std::process::id()));
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 100, 50, 255]))
            .save(&path)
            .unwrap();
        Self(path)
    }

    fn path(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn visible(near: bool, on_screen: bool, width: u32, height: u32) -> Option<Visible> {
    Some(Visible { near, on_screen, size: Size::new(width, height) })
}

/// A loader on private pools, its inputs, and the owner keeping it alive.
struct Loader {
    path: Signal<Option<PathBuf>>,
    seen: Signal<Option<Visible>>,
    out: ReadSignal<Option<Image>>,
    _owner: Owner,
}

fn loader(io: &'static Pool, cpu: &'static Pool, path: Option<PathBuf>) -> Loader {
    let ((path, seen, out), owner) = create_root(|| {
        let path = signal(path);
        let seen = signal(None::<Visible>);
        let out = load(io, cpu, path.into_prop(), seen.read_only(), false);
        (path, seen, out)
    });
    Loader { path, seen, out, _owner: owner }
}

fn size_of(out: ReadSignal<Option<Image>>) -> Option<Size> {
    out.get().map(|image| image.size())
}

#[test]
fn nothing_loads_until_near_then_it_decodes_to_cover_the_box() {
    let mut event_loop = event_loop();
    let file = TempImage::new("cover", 40, 20);
    let l = loader(private_pool(1), private_pool(1), file.path());
    run_for(&mut event_loop, 30);
    assert_eq!(l.out.get(), None, "no box seen yet");
    l.seen.set(visible(false, false, 10, 10));
    run_for(&mut event_loop, 30);
    assert_eq!(l.out.get(), None, "far away");

    l.seen.set(visible(true, false, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());
    assert_eq!(size_of(l.out), Some(Size::new(20, 10)), "covers 10x10, aspect kept");
}

#[test]
fn a_box_with_no_size_gets_the_full_image_and_growing_to_it_reloads_nothing() {
    let mut event_loop = event_loop();
    let file = TempImage::new("natural", 40, 20);
    let l = loader(private_pool(1), private_pool(1), file.path());
    l.seen.set(visible(true, true, 0, 0));
    run_until(&mut event_loop, || l.out.get().is_some());
    let first = l.out.get().unwrap();
    assert_eq!(first.size(), Size::new(40, 20));

    // The view takes the image's size, at scale 1 and then 2.
    l.seen.set(visible(true, true, 40, 20));
    l.seen.set(visible(true, true, 80, 40));
    run_for(&mut event_loop, 50);
    assert_eq!(l.out.get(), Some(first), "the same image: never decoded again");
}

#[test]
fn going_on_or_off_screen_reloads_nothing() {
    let mut event_loop = event_loop();
    let file = TempImage::new("flip", 40, 20);
    let l = loader(private_pool(1), private_pool(1), file.path());
    l.seen.set(visible(true, false, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());
    let first = l.out.get().unwrap();
    l.seen.set(visible(true, true, 10, 10));
    l.seen.set(visible(true, false, 10, 10));
    run_for(&mut event_loop, 50);
    assert_eq!(l.out.get(), Some(first));
}

#[test]
fn far_away_frees_the_image_and_near_again_loads_it_again() {
    let mut event_loop = event_loop();
    let file = TempImage::new("far", 40, 20);
    let l = loader(private_pool(1), private_pool(1), file.path());
    l.seen.set(visible(true, true, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());
    let first = l.out.get().unwrap();

    l.seen.set(visible(false, false, 10, 10));
    assert_eq!(l.out.get(), None, "freed at once");
    l.seen.set(visible(true, false, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());
    assert_ne!(l.out.get(), Some(first), "a new decode");
}

#[test]
fn a_new_path_keeps_the_old_image_up_until_the_new_one_is_ready() {
    let mut event_loop = event_loop();
    let (a, b) = (TempImage::new("old", 40, 20), TempImage::new("new", 20, 40));
    let l = loader(private_pool(1), private_pool(1), a.path());
    l.seen.set(visible(true, true, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());
    let old = l.out.get().unwrap();

    l.path.set(b.path());
    assert_eq!(l.out.get(), Some(old), "still up while the new one loads");
    run_until(&mut event_loop, || size_of(l.out) == Some(Size::new(10, 20)));
    assert_eq!(size_of(l.out), Some(Size::new(10, 20)));

    l.path.set(None);
    assert_eq!(l.out.get(), None, "no file: nothing");
}

#[test]
fn a_file_that_cannot_be_loaded_shows_nothing() {
    let mut event_loop = event_loop();
    let good = TempImage::new("good", 40, 20);
    let broken = std::env::temp_dir().join(format!("shellous-test-{}-broken", std::process::id()));
    std::fs::write(&broken, b"not an image").unwrap();
    let l = loader(private_pool(1), private_pool(1), good.path());
    l.seen.set(visible(true, true, 10, 10));
    run_until(&mut event_loop, || l.out.get().is_some());

    l.path.set(Some(broken.clone()));
    run_until(&mut event_loop, || l.out.get().is_none());
    assert_eq!(l.out.get(), None, "undecodable");

    l.path.set(good.path());
    run_until(&mut event_loop, || l.out.get().is_some());
    l.path.set(Some(Path::new("/nonexistent/shellous.png").to_owned()));
    run_until(&mut event_loop, || l.out.get().is_none());
    assert_eq!(l.out.get(), None, "unreadable");
    let _ = std::fs::remove_file(broken);
}

#[test]
fn a_waiting_read_moves_up_when_its_view_comes_on_screen_and_back_when_it_leaves() {
    let _event_loop = event_loop();
    let (io, cpu) = (private_pool(1), private_pool(1));
    let _busy = occupy(io);
    let file = TempImage::new("read", 40, 20);
    let (x, y) = (loader(io, cpu, file.path()), loader(io, cpu, file.path()));
    x.seen.set(visible(true, false, 10, 10));
    y.seen.set(visible(true, false, 10, 10));
    assert_eq!(queued_priorities(io), [Priority::Low, Priority::Low]);
    y.seen.set(visible(true, true, 10, 10));
    assert_eq!(queued_priorities(io), [Priority::Low, Priority::Normal]);
    y.seen.set(visible(true, false, 10, 10));
    assert_eq!(queued_priorities(io), [Priority::Low, Priority::Low]);
}

#[test]
fn a_waiting_decode_moves_up_when_its_view_comes_on_screen() {
    let mut event_loop = event_loop();
    let (io, cpu) = (private_pool(1), private_pool(1));
    let busy = occupy(cpu);
    let file = TempImage::new("decode", 40, 20);
    let (x, y) = (loader(io, cpu, file.path()), loader(io, cpu, file.path()));
    // Both read, and their decodes queued, `x`'s first; then `y` scrolls on
    // screen.
    x.seen.set(visible(true, false, 10, 10));
    y.seen.set(visible(true, false, 10, 10));
    run_until(&mut event_loop, || queued_priorities(cpu).len() == 2);
    assert_eq!(queued_priorities(cpu), [Priority::Low, Priority::Low]);
    y.seen.set(visible(true, true, 10, 10));
    assert_eq!(queued_priorities(cpu), [Priority::Low, Priority::Normal]);

    let order = Rc::new(RefCell::new(Vec::new()));
    for (name, out) in [("x", x.out), ("y", y.out)] {
        let order = Rc::clone(&order);
        effect(move || {
            if out.get().is_some() {
                order.borrow_mut().push(name);
            }
        });
    }
    drop(busy);
    run_until(&mut event_loop, || order.borrow().len() == 2);
    assert_eq!(*order.borrow(), ["y", "x"]);
}

#[test]
fn image_file_loads_once_painted_and_keeps_other_visibility_handlers() {
    let mut event_loop = event_loop();
    let file = TempImage::new("view", 40, 20);
    let watched = Rc::new(Cell::new(None));
    let w = Rc::clone(&watched);
    let mut ui =
        Ui::new(image_file(file.path()).size(10, 10).on_visible(move |v: Visible| w.set(Some(v))));
    let size = Size::new(50, 50);

    assert_eq!(ui.paint(size, 1.0, |quads, _, _| quads.len()), 0, "nothing to draw yet");
    assert!(watched.get().is_some_and(|v| v.on_screen), "the app's own handler still runs");
    run_until(&mut event_loop, || ui.paint(size, 1.0, |quads, _, _| quads.len()) > 0);
    assert!(ui.paint(size, 1.0, |quads, _, _| quads.len()) > 0, "drawn once loaded");
}
