//! Which parts of the surface changed since the last frame.

use shellous_types::{Rect, Size};

use super::edges::Edges;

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
pub(super) fn add_damage(rects: &mut Vec<Rect>, viewport: Size, bbox: Option<Edges>) {
    let Some(bbox) = bbox else { return };
    let Some(rect) = bbox.grown(1.0).intersect(Edges::of_size(viewport)).round_out() else {
        return;
    };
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
        let merged = rects.iter().copied().reduce(Rect::union).unwrap_or_default();
        rects.clear();
        rects.push(merged);
    }
    let area: u64 = rects.iter().map(|r| u64::from(r.width) * u64::from(r.height)).sum();
    let total = u64::from(viewport.width) * u64::from(viewport.height);
    // Past half the surface, one full damage is cheaper to describe.
    if area * 2 >= total { DamageKind::Full } else { DamageKind::Partial }
}
