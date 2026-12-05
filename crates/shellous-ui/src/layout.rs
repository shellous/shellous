//! The layout algorithm, as pure functions over sizes:
//! - [`content_size`]: bottom-up, what a container needs for its children;
//! - [`place_children`]: top-down, where each child goes inside a frame.
//!
//! The tree calls these with cached child measurements, so only changed
//! nodes are recomputed.

use crate::style::{Align, AlignSelf, Direction, Justify, LayoutStyle, Length};

/// Logical-pixel rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Bounds {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
}

impl Bounds {
    pub(crate) fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    /// The part of `self` inside `other`; empty (zero size) if none.
    pub(crate) fn intersect(&self, other: Bounds) -> Bounds {
        let (x0, y0) = (self.x.max(other.x), self.y.max(other.y));
        let (x1, y1) =
            ((self.x + self.w).min(other.x + other.w), (self.y + self.h).min(other.y + other.h));
        Bounds::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

/// What layout needs to know about a child.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Child {
    pub(crate) width: Length,
    pub(crate) height: Length,
    /// Fill weight on the parent's main axis when that size is `Fit`.
    pub(crate) grow: f32,
    /// Overrides the parent's alignment for this child.
    pub(crate) align_self: Option<AlignSelf>,
    /// The child's content size (padding included).
    pub(crate) measured: (f32, f32),
}

impl Child {
    /// The size the child asks for, for measuring its parent: fixed sizes
    /// as given, everything else by content.
    fn natural(&self) -> (f32, f32) {
        let pick = |len: Length, measured: f32| match len {
            Length::Px(v) => v,
            _ => measured,
        };
        (pick(self.width, self.measured.0), pick(self.height, self.measured.1))
    }
}

/// Content size of a container (padding included), from its children's
/// natural sizes. Leaves pass no children and add their own content.
pub(crate) fn content_size(style: &LayoutStyle, children: &[Child]) -> (f32, f32) {
    let p = style.padding;
    let gaps = style.gap * children.len().saturating_sub(1) as f32;
    let (w, h) =
        children.iter().map(Child::natural).fold((0.0f32, 0.0f32), |(w, h), (cw, ch)| match style
            .direction
        {
            Direction::Row => (w + cw, h.max(ch)),
            Direction::Column => (w.max(cw), h + ch),
            Direction::ZStack => (w.max(cw), h.max(ch)),
        });
    let (w, h) = match style.direction {
        Direction::Row => (w + gaps, h),
        Direction::Column => (w, h + gaps),
        Direction::ZStack => (w, h),
    };
    (w + p.left + p.right, h + p.top + p.bottom)
}

/// Frames for `children` inside a container occupying `frame`, appended to
/// `out` in child order. Appending into a reused buffer keeps layout
/// allocation-free.
pub(crate) fn place_children_into(
    style: &LayoutStyle,
    frame: Bounds,
    children: &[Child],
    out: &mut Vec<Bounds>,
) {
    let p = style.padding;
    let content = Bounds::new(
        frame.x + p.left,
        frame.y + p.top,
        (frame.w - p.left - p.right).max(0.0),
        (frame.h - p.top - p.bottom).max(0.0),
    );
    match style.direction {
        Direction::ZStack => {
            out.extend(children.iter().map(|c| place_overlapping(style.align, content, c)))
        }
        Direction::Row => place_line(style, content, children, true, out),
        Direction::Column => place_line(style, content, children, false, out),
    }
}

/// Size along an axis where the child is not competing for space: the
/// cross axis of a row/column, or either axis of a z-stack.
fn cross_size(len: Length, available: f32, measured: f32, align: Align) -> f32 {
    match len {
        Length::Px(v) => v,
        Length::Fraction(f) => f * available,
        Length::Fill(_) => available,
        Length::Fit if align == Align::Stretch => available,
        Length::Fit => measured,
    }
}

fn align_offset(align: Align, free: f32) -> f32 {
    match align {
        Align::Start | Align::Stretch => 0.0,
        Align::Center => free / 2.0,
        Align::End => free,
    }
}

fn place_overlapping(align: Align, content: Bounds, c: &Child) -> Bounds {
    let AlignSelf { x: ax, y: ay } = c.align_self.unwrap_or(AlignSelf { x: align, y: align });
    let w = cross_size(c.width, content.w, c.measured.0, ax);
    let h = cross_size(c.height, content.h, c.measured.1, ay);
    Bounds::new(
        content.x + align_offset(ax, content.w - w),
        content.y + align_offset(ay, content.h - h),
        w,
        h,
    )
}

fn place_line(
    style: &LayoutStyle,
    content: Bounds,
    children: &[Child],
    horizontal: bool,
    out: &mut Vec<Bounds>,
) {
    let n = children.len();
    if n == 0 {
        return;
    }
    let (main_avail, cross_avail) =
        if horizontal { (content.w, content.h) } else { (content.h, content.w) };
    let main_len = |c: &Child| {
        let (len, measured) =
            if horizontal { (c.width, c.measured.0) } else { (c.height, c.measured.1) };
        let len = if len == Length::Fit && c.grow > 0.0 { Length::Fill(c.grow) } else { len };
        (len, measured)
    };
    let cross_len =
        |c: &Child| if horizontal { (c.height, c.measured.1) } else { (c.width, c.measured.0) };

    // Main axis: fixed sizes first, then fills share what is left.
    let mut fixed = 0.0;
    let mut weights = 0.0;
    for c in children {
        match main_len(c) {
            (Length::Px(v), _) => fixed += v,
            (Length::Fraction(f), _) => fixed += f * main_avail,
            (Length::Fit, m) => fixed += m,
            (Length::Fill(w), _) => weights += w.max(0.0),
        }
    }
    let gaps = style.gap * (n - 1) as f32;
    let free = (main_avail - fixed - gaps).max(0.0);
    let main_size = |c: &Child| match main_len(c) {
        (Length::Px(v), _) => v,
        (Length::Fraction(f), _) => f * main_avail,
        (Length::Fit, m) => m,
        (Length::Fill(w), _) if weights > 0.0 => free * w.max(0.0) / weights,
        (Length::Fill(_), _) => 0.0,
    };

    // Fills take all free space; otherwise justify distributes it. Children
    // that overflow (negative leftover) stick out on the side they are not
    // aligned to, as in CSS: past the start with `End`, past both ends with
    // `Center`. Spacing modes never overlap them.
    let leftover = if weights > 0.0 { 0.0 } else { main_avail - fixed - gaps };
    let spare = leftover.max(0.0);
    let (start, between) = match style.justify {
        Justify::Start => (0.0, 0.0),
        Justify::Center => (leftover / 2.0, 0.0),
        Justify::End => (leftover, 0.0),
        Justify::SpaceBetween if n > 1 => (0.0, spare / (n - 1) as f32),
        Justify::SpaceBetween => (0.0, 0.0),
        Justify::SpaceAround => (spare / (2 * n) as f32, spare / n as f32),
        Justify::SpaceEvenly => (spare / (n + 1) as f32, spare / (n + 1) as f32),
    };

    let (main_origin, cross_origin) =
        if horizontal { (content.x, content.y) } else { (content.y, content.x) };
    let mut cursor = main_origin + start;
    out.extend(children.iter().map(|c| {
        let main = main_size(c);
        let (cl, cm) = cross_len(c);
        let align = c.align_self.map_or(style.align, |a| if horizontal { a.y } else { a.x });
        let cross = cross_size(cl, cross_avail, cm, align);
        let cross_pos = cross_origin + align_offset(align, cross_avail - cross);
        let bounds = if horizontal {
            Bounds::new(cursor, cross_pos, main, cross)
        } else {
            Bounds::new(cross_pos, cursor, cross, main)
        };
        cursor += main + style.gap + between;
        bounds
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Insets;

    fn place_children(style: &LayoutStyle, frame: Bounds, children: &[Child]) -> Vec<Bounds> {
        let mut out = Vec::new();
        place_children_into(style, frame, children, &mut out);
        out
    }

    fn fit(w: f32, h: f32) -> Child {
        Child {
            width: Length::Fit,
            height: Length::Fit,
            grow: 0.0,
            align_self: None,
            measured: (w, h),
        }
    }

    fn sized(width: Length, height: Length) -> Child {
        Child { width, height, grow: 0.0, align_self: None, measured: (0.0, 0.0) }
    }

    fn style(direction: Direction) -> LayoutStyle {
        LayoutStyle { direction, ..LayoutStyle::default() }
    }

    const FRAME: Bounds = Bounds { x: 0.0, y: 0.0, w: 100.0, h: 20.0 };

    #[test]
    fn row_fit_children_with_gap_and_padding() {
        let s = LayoutStyle {
            gap: 5.0,
            padding: Insets { left: 2.0, right: 2.0, top: 1.0, bottom: 1.0 },
            align: Align::Start,
            ..style(Direction::Row)
        };
        let out = place_children(&s, FRAME, &[fit(10.0, 4.0), fit(20.0, 6.0)]);
        assert_eq!(out, vec![Bounds::new(2.0, 1.0, 10.0, 4.0), Bounds::new(17.0, 1.0, 20.0, 6.0)]);
    }

    #[test]
    fn fill_weights_share_free_space() {
        let s = style(Direction::Row);
        let out = place_children(
            &s,
            FRAME,
            &[
                sized(Length::Px(10.0), Length::Px(5.0)),
                sized(Length::Fill(1.0), Length::Fit),
                sized(Length::Fill(3.0), Length::Fit),
            ],
        );
        assert_eq!(out[1].w, 22.5);
        assert_eq!(out[2].w, 67.5);
        assert_eq!(out[2].x, 32.5);
        assert_eq!(out[1].h, 20.0, "fit + stretch fills the cross axis");
    }

    #[test]
    fn fraction_is_of_content_box() {
        let s = LayoutStyle {
            padding: Insets { left: 10.0, right: 10.0, ..Insets::default() },
            ..style(Direction::Row)
        };
        let out = place_children(&s, FRAME, &[sized(Length::Fraction(0.5), Length::Px(4.0))]);
        assert_eq!(out[0].w, 40.0);
    }

    #[test]
    fn justify_modes() {
        let kids = [fit(10.0, 10.0), fit(10.0, 10.0)];
        let xs = |justify| {
            let s = LayoutStyle { justify, ..style(Direction::Row) };
            place_children(&s, FRAME, &kids).iter().map(|b| b.x).collect::<Vec<_>>()
        };
        assert_eq!(xs(Justify::Start), vec![0.0, 10.0]);
        assert_eq!(xs(Justify::Center), vec![40.0, 50.0]);
        assert_eq!(xs(Justify::End), vec![80.0, 90.0]);
        assert_eq!(xs(Justify::SpaceBetween), vec![0.0, 90.0]);
        assert_eq!(xs(Justify::SpaceAround), vec![20.0, 70.0]);
        assert_eq!(xs(Justify::SpaceEvenly), vec![80.0 / 3.0, 80.0 / 3.0 + 10.0 + 80.0 / 3.0]);
    }

    #[test]
    fn align_modes_on_cross_axis() {
        let ys = |align| {
            let s = LayoutStyle { align, ..style(Direction::Row) };
            let b = place_children(&s, FRAME, &[fit(10.0, 4.0)])[0];
            (b.y, b.h)
        };
        assert_eq!(ys(Align::Start), (0.0, 4.0));
        assert_eq!(ys(Align::Center), (8.0, 4.0));
        assert_eq!(ys(Align::End), (16.0, 4.0));
        assert_eq!(ys(Align::Stretch), (0.0, 20.0));
    }

    #[test]
    fn column_stacks_vertically() {
        let s = LayoutStyle { gap: 2.0, align: Align::Center, ..style(Direction::Column) };
        let frame = Bounds::new(0.0, 0.0, 50.0, 100.0);
        let out = place_children(&s, frame, &[fit(10.0, 5.0), fit(20.0, 5.0)]);
        assert_eq!(out, vec![Bounds::new(20.0, 0.0, 10.0, 5.0), Bounds::new(15.0, 7.0, 20.0, 5.0)]);
    }

    #[test]
    fn zstack_overlays_and_aligns_both_axes() {
        let s = LayoutStyle { align: Align::Center, ..style(Direction::ZStack) };
        let out = place_children(&s, FRAME, &[fit(100.0, 20.0), fit(10.0, 10.0)]);
        assert_eq!(out[0], FRAME);
        assert_eq!(out[1], Bounds::new(45.0, 5.0, 10.0, 10.0));
    }

    #[test]
    fn align_self_overrides_per_child() {
        // A z-stack placing three children: top-left, top-centre, bottom-right.
        let s = LayoutStyle { align: Align::Start, ..style(Direction::ZStack) };
        let at = |x, y| Child { align_self: Some(AlignSelf { x, y }), ..fit(10.0, 4.0) };
        let out = place_children(
            &s,
            FRAME,
            &[fit(10.0, 4.0), at(Align::Center, Align::Start), at(Align::End, Align::End)],
        );
        assert_eq!(out[0], Bounds::new(0.0, 0.0, 10.0, 4.0), "parent's align");
        assert_eq!(out[1], Bounds::new(45.0, 0.0, 10.0, 4.0));
        assert_eq!(out[2], Bounds::new(90.0, 16.0, 10.0, 4.0));

        // In a row only the vertical part applies.
        let row = LayoutStyle { align: Align::Start, ..style(Direction::Row) };
        let out = place_children(&row, FRAME, &[fit(10.0, 4.0), at(Align::End, Align::End)]);
        assert_eq!(out[1], Bounds::new(10.0, 16.0, 10.0, 4.0));
    }

    #[test]
    fn content_size_sums_main_and_maxes_cross() {
        let s = LayoutStyle {
            gap: 4.0,
            padding: Insets { left: 1.0, right: 1.0, top: 2.0, bottom: 2.0 },
            ..style(Direction::Row)
        };
        let kids = [fit(10.0, 3.0), sized(Length::Px(5.0), Length::Px(8.0)), fit(0.0, 1.0)];
        assert_eq!(content_size(&s, &kids), (10.0 + 5.0 + 0.0 + 8.0 + 2.0, 8.0 + 4.0));
        let stack = LayoutStyle { ..style(Direction::ZStack) };
        assert_eq!(content_size(&stack, &kids), (10.0, 8.0));
    }

    #[test]
    fn overflow_does_not_go_negative() {
        let s = LayoutStyle { justify: Justify::Center, ..style(Direction::Row) };
        let out = place_children(
            &s,
            FRAME,
            &[fit(80.0, 1.0), fit(80.0, 1.0), sized(Length::Fill(1.0), Length::Fit)],
        );
        assert_eq!(out[0].x, 0.0);
        assert_eq!(out[2].w, 0.0);
    }
}
