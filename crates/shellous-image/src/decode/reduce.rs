//! Area-averaged downscaling, fed one source row at a time.

use shellous_types::Size;

/// Scales pixels of `C` 8-bit samples down, one source row at a time: only
/// a row of the source and a row of the output are held while it runs.
///
/// Each output pixel is the exact mean of the source area it covers, source
/// pixels on its edges counted by the part inside it. Integer math
/// throughout; whole source pixels are only added, so it costs little more
/// than reading them.
pub(super) struct Reducer<const C: usize> {
    src: Size,
    out: Size,
    /// The source pixels each output column covers.
    cols: Vec<Span>,
    /// The source row being added, scaled across: weighted sums.
    row: Vec<u64>,
    /// The output row being built: weighted sums.
    acc: Vec<u64>,
    /// Source rows added so far.
    y: u32,
    /// Finished output rows.
    pixels: Vec<u8>,
}

/// The source pixels one output pixel covers when `s` pixels are scaled to
/// `o`: `len` of them from `first`. Weights are the part of each inside it,
/// in units of 1/`s` of an output pixel: `first_weight` and `last_weight`
/// for the two on its edges, `o` for whole ones in between. They add up to
/// `s`. With `len == 1`, the one pixel has `first_weight`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    first: u32,
    len: u32,
    first_weight: u32,
    last_weight: u32,
}

/// Output pixel `j` of `o`, from `s` source pixels (`o <= s`).
fn span(j: u32, s: u32, o: u32) -> Span {
    let (j, s, o) = (u64::from(j), u64::from(s), u64::from(o));
    // In units where a source pixel is `o` long and an output pixel `s`.
    let (start, end) = (j * s, (j + 1) * s);
    let first = start / o;
    let last = (end - 1) / o;
    Span {
        first: first as u32,
        len: (last - first + 1) as u32,
        first_weight: (((first + 1) * o).min(end) - start) as u32,
        last_weight: (end - last * o) as u32,
    }
}

impl<const C: usize> Reducer<C> {
    /// `out` must be no larger than `src` on either axis, and not empty.
    pub(super) fn new(src: Size, out: Size) -> Self {
        assert!(
            !out.is_empty() && out.width <= src.width && out.height <= src.height,
            "can only scale down: {src:?} to {out:?}",
        );
        let cols = (0..out.width).map(|x| span(x, src.width, out.width)).collect();
        let n = out.width as usize * C;
        Self {
            src,
            out,
            cols,
            row: vec![0; n],
            acc: vec![0; n],
            y: 0,
            pixels: Vec::with_capacity(n * out.height as usize),
        }
    }

    /// Adds the next source row: `src.width` pixels of `C` samples.
    /// Premultiply alpha first, or transparent pixels tint their neighbors.
    pub(super) fn push_row(&mut self, row: &[u8]) {
        assert_eq!(row.len(), self.src.width as usize * C, "row of the wrong width");
        if self.y == self.src.height {
            return;
        }

        // Across.
        let whole = u64::from(self.out.width);
        let row = row.as_chunks::<C>().0;
        for (out, span) in self.row.as_chunks_mut::<C>().0.iter_mut().zip(&self.cols) {
            let pixels = &row[span.first as usize..][..span.len as usize];
            let (first, rest) = pixels.split_first().expect("spans are not empty");
            let first_weight = u64::from(span.first_weight);
            let Some((last, middle)) = rest.split_last() else {
                *out = first.map(|v| u64::from(v) * first_weight);
                continue;
            };
            let mut sum = [0u64; C];
            for px in middle {
                for c in 0..C {
                    sum[c] += u64::from(px[c]);
                }
            }
            let last_weight = u64::from(span.last_weight);
            for c in 0..C {
                out[c] = u64::from(first[c]) * first_weight
                    + sum[c] * whole
                    + u64::from(last[c]) * last_weight;
            }
        }

        // Down: this row into the output row it lies in, or two.
        let (s, o) = (u64::from(self.src.height), u64::from(self.out.height));
        let (start, end) = (u64::from(self.y) * o, u64::from(self.y + 1) * o);
        let boundary = (start / s + 1) * s;
        if end < boundary {
            add(&mut self.acc, &self.row, o);
        } else {
            add(&mut self.acc, &self.row, boundary - start);
            self.emit();
            self.acc.fill(0);
            if end > boundary {
                add(&mut self.acc, &self.row, end - boundary);
            }
        }
        self.y += 1;
    }

    /// The finished row: weighted sums back to means.
    fn emit(&mut self) {
        let total = u64::from(self.src.width) * u64::from(self.src.height);
        self.pixels.extend(self.acc.iter().map(|&v| ((v + total / 2) / total) as u8));
    }

    /// The scaled pixels, `out` in size. `None` if fewer than `src.height`
    /// rows were added.
    pub(super) fn finish(self) -> Option<Vec<u8>> {
        (self.y == self.src.height).then_some(self.pixels)
    }
}

fn add(acc: &mut [u64], row: &[u64], weight: u64) {
    for (a, v) in acc.iter_mut().zip(row) {
        *a += v * weight;
    }
}

/// Gray, gray-alpha, RGB or RGBA (`channels` samples) to RGBA.
pub(super) fn to_rgba(pixels: Vec<u8>, channels: usize) -> Vec<u8> {
    if channels == 4 {
        return pixels;
    }
    let mut rgba = Vec::with_capacity(pixels.len() / channels * 4);
    for p in pixels.chunks_exact(channels) {
        rgba.extend_from_slice(&match *p {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            _ => unreachable!("{channels} channels"),
        });
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reduce<const C: usize>(src: Size, out: Size, pixels: &[u8]) -> Vec<u8> {
        let mut reducer = Reducer::<C>::new(src, out);
        for row in pixels.chunks(src.width as usize * C) {
            reducer.push_row(row);
        }
        reducer.finish().unwrap()
    }

    #[test]
    fn halving_averages_blocks() {
        #[rustfmt::skip]
        let src = [
            0, 100,   10, 10,
            200, 100, 30, 50,
        ];
        assert_eq!(reduce::<1>(Size::new(4, 2), Size::new(2, 1), &src), [100, 25]);
    }

    #[test]
    fn uneven_scales_split_edge_pixels() {
        // 3 -> 2: the middle pixel is half in each output pixel.
        let out = reduce::<1>(Size::new(3, 1), Size::new(2, 1), &[0, 90, 180]);
        // (0 + 45) / 1.5 = 30, (45 + 180) / 1.5 = 150.
        assert_eq!(out, [30, 150]);
        let out = reduce::<1>(Size::new(1, 3), Size::new(1, 2), &[0, 90, 180]);
        assert_eq!(out, [30, 150]);
    }

    #[test]
    fn matches_the_exact_area_average_on_every_channel() {
        let (w, h, c) = (37, 23, 3);
        let pixels: Vec<u8> = (0..w * h * c).map(|i| (i * 7 % 251) as u8).collect();
        let (ow, oh) = (10, 7);
        let ours = reduce::<3>(Size::new(w, h), Size::new(ow, oh), &pixels);

        // Every source pixel weighted by how much of it lies in the
        // output pixel, in floating point.
        let overlap = |o: u32, out: u32, src: u32, i: u32| {
            let scale = f64::from(src) / f64::from(out);
            let (start, end) = (f64::from(o) * scale, f64::from(o + 1) * scale);
            (end.min(f64::from(i + 1)) - start.max(f64::from(i))).max(0.0)
        };
        for (i, &got) in ours.iter().enumerate() {
            let (ch, px) = (i % c as usize, (i / c as usize) as u32);
            let (ox, oy) = (px % ow, px / ow);
            let (mut sum, mut area) = (0.0, 0.0);
            for y in 0..h {
                for x in 0..w {
                    let a = overlap(ox, ow, w, x) * overlap(oy, oh, h, y);
                    sum += a * f64::from(pixels[((y * w + x) * c) as usize + ch]);
                    area += a;
                }
            }
            let want = sum / area;
            assert!((f64::from(got) - want).abs() <= 0.5, "sample {i}: {got}, not {want:.2}");
        }
    }

    #[test]
    fn short_input_is_not_finished() {
        let mut reducer = Reducer::<1>::new(Size::new(2, 2), Size::new(1, 1));
        reducer.push_row(&[1, 2]);
        assert!(reducer.finish().is_none());
    }
}
