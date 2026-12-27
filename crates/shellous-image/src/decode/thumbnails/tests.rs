use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use shellous_types::Size;

use super::*;
use crate::upload;

/// An empty directory of its own for `test`, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shellous-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A `width x height` PNG with some detail, written to `path`.
fn write_image(path: &Path, width: u32, height: u32) -> (Vec<u8>, SystemTime) {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 7 * 30) as u8])
    });
    image.save(path).unwrap();
    (fs::read(path).unwrap(), fs::metadata(path).unwrap().modified().unwrap())
}

fn cached_files(root: &Path) -> Vec<String> {
    let mut files: Vec<String> = SIZES
        .iter()
        .flat_map(|(_, dir)| fs::read_dir(root.join(dir)).into_iter().flatten())
        .map(|entry| {
            let path = entry.unwrap().path();
            let dir = path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
            format!("{dir}/{}", path.file_name().unwrap().to_string_lossy())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn names_match_other_programs() {
    // The spec's own example.
    assert_eq!(
        file_name("file:///home/jens/photos/me.png"),
        "c6ee772d9e49320e97ec29a7eb5b1697.png"
    );
    // Escaped as GLib escapes paths.
    assert_eq!(
        file_uri(Path::new("/home/a b/ü#x(1),=@~.jpg")).unwrap(),
        "file:///home/a%20b/%C3%BC%23x(1),=@~.jpg"
    );
}

#[test]
fn a_thumbnail_is_saved_once_and_found_after() {
    let dir = TempDir::new("thumbnail-roundtrip");
    let root = dir.0.join("thumbnails");
    let file = dir.0.join("wall paper.png");
    let (bytes, modified) = write_image(&file, 1200, 600);
    let (target, fit) = (Size::new(224, 126), Fit::Cover);

    assert_eq!(lookup_in(&root, &file, target, fit), None, "nothing cached yet");
    let image = create_in(&root, &file, &bytes, modified, target, fit).unwrap();
    assert_eq!(image.size(), Size::new(252, 126));
    // The smallest size that covers the box: 256 px, as 256x128.
    let name = file_name(&file_uri(&file).unwrap());
    assert_eq!(cached_files(&root), [format!("large/{name}")]);

    let cached = lookup_in(&root, &file, target, fit).expect("found next time");
    let thumb = describe(&cached).unwrap();
    assert_eq!(thumb.uri, file_uri(&file).unwrap());
    assert_eq!(thumb.size, Size::new(256, 128));
    assert_eq!(thumb.original, Some(Size::new(1200, 600)));
    // Shows the same as the image made while saving it.
    let again = Image::from_bytes_scaled(&cached, target, fit).unwrap();
    assert_eq!(again.size(), image.size());
    let (a, b) = (upload::take(image.id()).unwrap().data, upload::take(again.id()).unwrap().data);
    assert_eq!(a, b);

    // A bigger box needs a bigger thumbnail: that one is missing.
    assert_eq!(lookup_in(&root, &file, Size::new(600, 300), fit), None);
}

#[test]
fn a_changed_file_gets_a_new_thumbnail() {
    let dir = TempDir::new("thumbnail-stale");
    let root = dir.0.join("thumbnails");
    let file = dir.0.join("a.png");
    let (bytes, modified) = write_image(&file, 1200, 600);
    let (target, fit) = (Size::new(100, 50), Fit::Contain);
    create_in(&root, &file, &bytes, modified, target, fit).unwrap();
    assert!(lookup_in(&root, &file, target, fit).is_some());

    let later = modified + Duration::from_secs(10);
    fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    assert_eq!(lookup_in(&root, &file, target, fit), None, "stale");
}

#[test]
fn small_files_and_big_boxes_are_not_cached() {
    let dir = TempDir::new("thumbnail-skip");
    let root = dir.0.join("thumbnails");
    let file = dir.0.join("small.png");
    // Hardly bigger than its 256 px thumbnail would be.
    let (bytes, modified) = write_image(&file, 400, 200);
    let image = create_in(&root, &file, &bytes, modified, Size::new(224, 126), Fit::Cover);
    assert_eq!(image.unwrap().size(), Size::new(252, 126));
    // Bigger than the largest thumbnail.
    let big = dir.0.join("big.png");
    let (bytes, modified) = write_image(&big, 3000, 1500);
    let image = create_in(&root, &big, &bytes, modified, Size::new(1920, 1080), Fit::Cover);
    assert_eq!(image.unwrap().size(), Size::new(2160, 1080));
    assert!(cached_files(&root).is_empty());
}

#[test]
fn thumbnails_must_show_the_box_sharply() {
    let wide = Size::new(512, 128);
    // Covering 224x126 needs 504x126: just fits.
    assert!(sharp_enough(wide, None, Size::new(224, 126), Fit::Cover));
    assert!(!sharp_enough(wide, None, Size::new(224, 140), Fit::Cover));
    // Too small, but it is the whole image: as sharp as it gets.
    assert!(sharp_enough(wide, Some(wide), Size::new(1000, 1000), Fit::Cover));
}

#[test]
fn transparent_thumbnails_are_stored_straight() {
    assert_eq!(unpremultiplied(&[50, 25, 0, 128, 9, 9, 9, 0]), [100, 50, 0, 128, 9, 9, 9, 0]);
}
