//! Which parts of the surface changed since the last frame.

use shellous_types::{Rect, Size};

/// What changed on screen since the last frame, in buffer pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Damage<'a> {
    /// Nothing visible changed: presenting can be skipped.
    None,
    /// Only these regions changed.
    Partial(&'a [Rect]),
    /// Everything changed (first frame, resize, or large changes).
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DamageKind {
    None,
    Partial,
    Full,
}

/// Above this many damage rects they are merged into one.
const MAX_DAMAGE_RECTS: usize = 8;

/// Adds a quad bounding box (buffer pixels) to the damage list, grown by
/// 1px for anti-aliasing and clipped to the surface.
pub(super) fn add_damage(rects: &mut Vec<Rect>, viewport: Size, bbox: Option<[f32; 4]>) {
    let Some([x, y, w, h]) = bbox else { return };
    let x0 = ((x - 1.0).floor().max(0.0)) as i32;
    let y0 = ((y - 1.0).floor().max(0.0)) as i32;
    let x1 = ((x + w + 1.0).ceil() as i32).min(viewport.width as i32);
    let y1 = ((y + h + 1.0).ceil() as i32).min(viewport.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let rect = Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
    // A node that only changed color has the same old and new box. Past
    // `MAX_DAMAGE_RECTS` they are merged into one anyway: skip the search,
    // which would make a frame touching many nodes quadratic.
    if rects.len() > MAX_DAMAGE_RECTS || !rects.contains(&rect) {
        rects.push(rect);
    }
}

pub(super) fn finish_damage(rects: &mut Vec<Rect>, viewport: Size) -> DamageKind {
    if rects.is_empty() {
        return DamageKind::None;
    }
    if rects.len() > MAX_DAMAGE_RECTS {
        let merged = rects.iter().copied().reduce(union).unwrap_or_default();
        rects.clear();
        rects.push(merged);
    }
    let area: u64 = rects.iter().map(|r| u64::from(r.width) * u64::from(r.height)).sum();
    let total = u64::from(viewport.width) * u64::from(viewport.height);
    // Past half the surface, one full damage is cheaper to describe.
    if area * 2 >= total { DamageKind::Full } else { DamageKind::Partial }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width as i32).max(b.x + b.width as i32);
    let y1 = (a.y + a.height as i32).max(b.y + b.height as i32);
    Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)
}
