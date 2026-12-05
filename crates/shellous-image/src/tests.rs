use shellous_types::Size;

use crate::{Fit, Image, ImageError, premultiply, upload};

#[test]
fn premultiplies_and_rounds() {
    let mut px = [255, 128, 0, 128, 10, 20, 30, 255, 200, 200, 200, 0];
    premultiply(&mut px);
    assert_eq!(px, [128, 64, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0]);
}

#[test]
fn rejects_wrong_pixel_count_and_empty_size() {
    assert!(matches!(
        Image::from_rgba(Size::new(2, 2), vec![0; 15]),
        Err(ImageError::PixelCount { .. })
    ));
    assert!(matches!(
        Image::from_rgba(Size::new(0, 2), vec![]),
        Err(ImageError::InvalidSize { .. })
    ));
}

#[test]
fn pixels_are_taken_once_and_texture_freed_on_drop() {
    let image = Image::from_rgba(Size::new(1, 1), vec![255, 0, 0, 255]).unwrap();
    let id = image.id();
    let copy = image.clone();
    assert_eq!(copy, image);

    let pixels = upload::take(id).expect("pending until uploaded");
    assert_eq!(pixels.size, Size::new(1, 1));
    assert_eq!(pixels.data, [255, 0, 0, 255]);
    assert!(upload::take(id).is_none(), "the CPU copy is gone after upload");

    let freed = || {
        let mut out = Vec::new();
        upload::take_freed(&mut out);
        out.contains(&id)
    };
    drop(image);
    assert!(!freed(), "a clone still holds it");
    drop(copy);
    assert!(freed());
}

#[test]
fn never_drawn_image_frees_nothing_on_the_gpu() {
    let image = Image::from_rgba(Size::new(1, 1), vec![0; 4]).unwrap();
    let id = image.id();
    drop(image);
    let mut out = Vec::new();
    upload::take_freed(&mut out);
    assert!(!out.contains(&id));
    assert!(upload::take(id).is_none(), "pixels dropped with the image");
}

#[test]
fn scaled_sizes() {
    use crate::decode::scaled_size;
    let src = Size::new(3840, 2160);
    // Cover: the box's taller side decides.
    assert_eq!(scaled_size(src, Size::new(256, 256), Fit::Cover), Size::new(455, 256));
    assert_eq!(scaled_size(src, Size::new(256, 256), Fit::Contain), Size::new(256, 144));
    assert_eq!(scaled_size(src, Size::new(256, 256), Fit::Fill), Size::new(256, 256));
    // Never up.
    assert_eq!(
        scaled_size(Size::new(100, 50), Size::new(400, 400), Fit::Cover),
        Size::new(100, 50)
    );
}

#[test]
fn decodes_and_scales_png() {
    let mut png = Vec::new();
    let source = image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 100, 50, 128]));
    source.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();

    let full = Image::from_bytes(&png).unwrap();
    assert_eq!(full.size(), Size::new(64, 32));

    let thumb = Image::from_bytes_scaled(&png, Size::new(8, 8), Fit::Contain).unwrap();
    assert_eq!(thumb.size(), Size::new(8, 4));
    let pixels = upload::take(thumb.id()).unwrap();
    // A flat color stays flat through scaling, and comes out premultiplied.
    assert_eq!(&pixels.data[..4], &[100, 50, 25, 128]);
}

#[test]
fn transparent_pixels_do_not_tint_their_neighbors_when_scaled() {
    // Opaque red next to fully transparent green: the green must vanish.
    let source = image::RgbaImage::from_fn(2, 1, |x, _| {
        if x == 0 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 255, 0, 0]) }
    });
    let mut png = Vec::new();
    source.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();

    let scaled = Image::from_bytes_scaled(&png, Size::new(1, 1), Fit::Fill).unwrap();
    let [r, g, b, a] = pixels_at(&scaled, &[(0, 0)])[0];
    assert_eq!((g, b), (0, 0), "no green from the transparent pixel");
    assert!(r.abs_diff(128) <= 1 && a.abs_diff(128) <= 1, "half-covered red: {:?}", [r, g, b, a]);
}

#[test]
fn quarter_turns_swap_the_sides() {
    use crate::decode::oriented;
    use image::metadata::Orientation;
    let size = Size::new(400, 300);
    assert_eq!(oriented(size, Orientation::Rotate90), Size::new(300, 400));
    assert_eq!(oriented(size, Orientation::Rotate270FlipH), Size::new(300, 400));
    assert_eq!(oriented(size, Orientation::Rotate180), size);
    assert_eq!(oriented(size, Orientation::FlipHorizontal), size);
}

/// [`two_color_jpeg`] with an EXIF note: "turn 90 degrees clockwise to show".
fn sideways_jpeg() -> Vec<u8> {
    use image::ImageEncoder;
    // A little-endian TIFF header and one IFD entry: Orientation (0x0112),
    // one SHORT, value 6.
    #[rustfmt::skip]
    let exif = vec![
        b'I', b'I', 42, 0, 8, 0, 0, 0,
        1, 0,
        0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0,
        0, 0, 0, 0,
    ];
    let image = image::load_from_memory(&two_color_jpeg()).unwrap().into_rgb8();
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.encode_image(&image).unwrap();
    bytes
}

#[test]
fn photos_are_turned_upright_at_full_and_reduced_scale() {
    let jpeg = sideways_jpeg();
    let is_red = |p: [u8; 4]| p[0] > 150 && p[2] < 80;
    let is_blue = |p: [u8; 4]| p[2] > 150 && p[0] < 80;

    // Stored 256x128 with red on the left: shown 128x256 with red on top.
    let full = Image::from_bytes(&jpeg).unwrap();
    assert_eq!(full.size(), Size::new(128, 256));
    let [top, bottom] = pixels_at(&full, &[(64, 10), (64, 245)]).try_into().unwrap();
    assert!(is_red(top) && is_blue(bottom), "full: top {top:?}, bottom {bottom:?}");

    // A quarter of the shown size: decoded at reduced scale, then turned.
    let thumb = Image::from_bytes_scaled(&jpeg, Size::new(32, 64), Fit::Cover).unwrap();
    assert_eq!(thumb.size(), Size::new(32, 64));
    let [top, bottom] = pixels_at(&thumb, &[(16, 3), (16, 60)]).try_into().unwrap();
    assert!(is_red(top) && is_blue(bottom), "thumbnail: top {top:?}, bottom {bottom:?}");
}

/// A 256x128 JPEG: left half red, right half blue.
fn two_color_jpeg() -> Vec<u8> {
    let image = image::RgbImage::from_fn(256, 128, |x, _| {
        if x < 128 { image::Rgb([220, 20, 20]) } else { image::Rgb([20, 20, 220]) }
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode_image(&image)
        .unwrap();
    bytes
}

/// The RGBA pixels at `points` of a decoded image (its CPU copy is taken).
fn pixels_at(image: &Image, points: &[(u32, u32)]) -> Vec<[u8; 4]> {
    let pixels = upload::take(image.id()).unwrap();
    points
        .iter()
        .map(|&(x, y)| {
            let i = ((y * pixels.size.width + x) * 4) as usize;
            pixels.data[i..i + 4].try_into().unwrap()
        })
        .collect()
}

#[test]
fn small_jpeg_thumbnails_decode_at_reduced_scale_with_the_same_colors() {
    let bytes = two_color_jpeg();
    // A quarter of the size: decoded at 1/4 in the IDCT, then exact.
    let thumb = Image::from_bytes_scaled(&bytes, Size::new(64, 32), Fit::Cover).unwrap();
    assert_eq!(thumb.size(), Size::new(64, 32));
    let full = Image::from_bytes(&bytes).unwrap();
    // Same colors as the full decode, well inside each half.
    let small = pixels_at(&thumb, &[(8, 16), (56, 16)]);
    let large = pixels_at(&full, &[(32, 64), (224, 64)]);
    for (a, b) in small.iter().zip(&large) {
        assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 6), "{a:?} vs {b:?}");
    }
}

/// A PNG with a header claiming `width x height` and no pixel data.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for b in bytes {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        let body = [&kind[..], data].concat();
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(&body);
        png.extend(crc32(&body).to_be_bytes());
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let ihdr = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat(); // 8-bit RGBA
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &[]);
    chunk(&mut png, b"IEND", &[]);
    png
}

#[test]
fn too_large_images_are_refused_from_their_header() {
    // 20000 x 20000 RGBA would need 1.6 GB: refused before any decoding
    // (the file has no pixel data at all).
    let result = Image::from_bytes(&png_header(20_000, 20_000));
    assert!(
        matches!(result, Err(ImageError::TooLarge { width: 20_000, height: 20_000 })),
        "{result:?}"
    );
}
