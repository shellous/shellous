//! Turning nodes into quads.

use std::hash::{Hash, Hasher};

use rustc_hash::FxHasher;
use shellous_gfx::Quad;
use shellous_image::{Fit, Image};
use shellous_text::{TextLayout, with_atlas};
use shellous_types::{Rect, Rgba, Size};
use slotmap::SlotMap;

use super::damage::add_damage;
use super::visible::note_visibility;
use super::{Content, Drawn, Node, NodeId, Paint, PaintCtx};
use crate::layout::Bounds;

/// What `node`'s children inherit when it is painted with `ctx`.
/// `node.visual` must be up to date (painting sets it before the children).
pub(super) fn child_ctx(node: &Node, ctx: PaintCtx, scale: f32) -> PaintCtx {
    let (sx, sy) = match &node.content {
        Content::Viewport(v) => v.offset(),
        _ => (0.0, 0.0),
    };
    let clip = if clips(node) {
        // Snapped like the node's own box, so the clip edge and the box
        // edge are the same pixel.
        let own = snap(node.visual, scale).unwrap_or([0.0; 4]);
        Some(match ctx.clip {
            Some(c) => [c[0].max(own[0]), c[1].max(own[1]), c[2].min(own[2]), c[3].min(own[3])],
            None => own,
        })
    } else {
        ctx.clip
    };
    PaintCtx {
        origin: (ctx.origin.0 + node.frame.x, ctx.origin.1 + node.frame.y),
        offset: (
            ctx.offset.0 + node.paint.translate.0 - sx,
            ctx.offset.1 + node.paint.translate.1 - sy,
        ),
        opacity: ctx.opacity * node.paint.opacity,
        clip,
    }
}

/// Whether `node` draws its children only inside its box: it clips, or is
/// a viewport.
pub(super) fn clips(node: &Node) -> bool {
    node.paint.clip || matches!(node.content, Content::Viewport(_))
}

/// One display-list rebuild. Borrows the tree's parts separately so glyphs
/// can be pushed while nodes are read.
pub(super) struct Painter<'a> {
    pub(super) nodes: &'a mut SlotMap<NodeId, Node>,
    pub(super) quads: &'a mut Vec<Quad>,
    pub(super) scale: f32,
    pub(super) damage: &'a mut Vec<Rect>,
    pub(super) viewport_px: Size,
    pub(super) atlas_full: &'a mut bool,
    pub(super) visible_changes: &'a mut Vec<NodeId>,
}

impl Painter<'_> {
    /// Emits `id`'s quads, then its children's (on top).
    pub(super) fn paint(&mut self, id: NodeId, ctx: PaintCtx) {
        let Some(node) = self.nodes.get(id) else { return };
        let start = self.quads.len();
        let visual = emit(node, ctx, self.scale, self.quads, self.atlas_full);
        let len = self.quads.len() - start;
        let drawn = summarize(&self.quads[start..]);

        let node = &mut self.nodes[id];
        node.visual = visual;
        node.ctx = ctx;
        node.range = (start, len);
        node.ready = true;
        if node.handlers.on_visible.is_some() {
            note_visibility(node, id, ctx, self.scale, self.viewport_px, self.visible_changes);
        }
        if drawn != node.drawn {
            add_damage(self.damage, self.viewport_px, node.drawn.map(|d| d.bbox));
            add_damage(self.damage, self.viewport_px, drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        let child_ctx = child_ctx(node, ctx, self.scale);
        for i in 0..self.nodes[id].children.len() {
            let child = self.nodes[id].children[i];
            self.paint(child, child_ctx);
        }
    }
}

/// Appends `node`'s own quads (background, glyphs) to `out` and returns
/// where it is drawn, absolute logical pixels.
pub(super) fn emit(
    node: &Node,
    ctx: PaintCtx,
    scale: f32,
    out: &mut Vec<Quad>,
    atlas_full: &mut bool,
) -> Bounds {
    let offset = (ctx.offset.0 + node.paint.translate.0, ctx.offset.1 + node.paint.translate.1);
    let opacity = ctx.opacity * node.paint.opacity;
    let f = node.frame;
    let (x, y) = (ctx.origin.0 + f.x, ctx.origin.1 + f.y);
    let visual = Bounds::new(x + offset.0, y + offset.1, f.w, f.h);

    // Scrolled out of a clipping ancestor: nothing to draw, and no glyphs to
    // rasterize or image to upload for it.
    if let Some(clip) = ctx.clip
        && !matches!(node.content, Content::Fragment)
        && snap(visual, scale).is_none_or(|[x0, y0, x1, y1]| {
            x1 + 1.0 <= clip[0] || y1 + 1.0 <= clip[1] || x0 - 1.0 >= clip[2] || y0 - 1.0 >= clip[3]
        })
    {
        return visual;
    }
    let start = out.len();

    match &node.content {
        Content::Fragment => {}
        Content::Box | Content::Viewport(_) => {
            if let Some(quad) = make_quad(&node.paint, visual, opacity, scale) {
                out.push(quad);
            }
        }
        Content::Text(text) => {
            if let Some(quad) = make_quad(&node.paint, visual, opacity, scale) {
                out.push(quad);
            }
            if let Some(layout) = &text.layout
                && opacity > 0.0
            {
                emit_glyphs(out, layout, text.color, visual, opacity, scale, atlas_full);
            }
        }
        Content::Image(content) => {
            // Background under the image, border over it.
            let paint = &node.paint;
            out.extend(box_quad(paint, paint.background, 0.0, visual, opacity, scale));
            if let Some(image) = &content.image {
                out.extend(image_quad(image, content.fit, paint, visual, opacity, scale));
            }
            out.extend(box_quad(paint, None, paint.border_width, visual, opacity, scale));
        }
    }

    // Partly visible: each quad carries the clip; quads wholly outside go.
    if let Some(clip) = ctx.clip {
        let mut kept = start;
        for i in start..out.len() {
            if let Some(quad) = out[i].clipped(clip) {
                out[kept] = quad;
                kept += 1;
            }
        }
        out.truncate(kept);
    }
    visual
}

/// The quad showing `image` in box `b` (logical pixels) with `fit`, with
/// the box's corner radii.
fn image_quad(
    image: &Image,
    fit: Fit,
    paint: &Paint,
    b: Bounds,
    opacity: f32,
    scale: f32,
) -> Option<Quad> {
    let [x0, y0, x1, y1] = snap(b, scale)?;
    if opacity <= 0.0 {
        return None;
    }
    let (bw, bh) = (x1 - x0, y1 - y0);
    let (iw, ih) = (image.width() as f32, image.height() as f32);
    let (rect, uv) = match fit {
        Fit::Fill => ([x0, y0, bw, bh], [0.0, 0.0, 1.0, 1.0]),
        Fit::Cover => {
            // Show the centre of the image, cropped to the box's shape.
            let (box_aspect, image_aspect) = (bw / bh, iw / ih);
            let uv = if image_aspect > box_aspect {
                let w = box_aspect / image_aspect;
                [(1.0 - w) / 2.0, 0.0, (1.0 + w) / 2.0, 1.0]
            } else {
                let h = image_aspect / box_aspect;
                [0.0, (1.0 - h) / 2.0, 1.0, (1.0 + h) / 2.0]
            };
            ([x0, y0, bw, bh], uv)
        }
        Fit::Contain => {
            let s = (bw / iw).min(bh / ih);
            let (w, h) = ((iw * s).round().max(1.0), (ih * s).round().max(1.0));
            let (x, y) = (x0 + ((bw - w) / 2.0).round(), y0 + ((bh - h) / 2.0).round());
            ([x, y, w, h], [0.0, 0.0, 1.0, 1.0])
        }
    };
    Some(
        Quad::image(rect, uv, image.id(), opacity)
            .radii(paint.radius.map(|r| r * scale).to_array()),
    )
}

/// Glyph quads for a text node: left-aligned, vertically centered in its
/// frame, on whole buffer pixels.
fn emit_glyphs(
    quads: &mut Vec<Quad>,
    layout: &TextLayout,
    color: Rgba,
    frame: Bounds,
    opacity: f32,
    scale: f32,
    atlas_full: &mut bool,
) {
    let color = Rgba { a: color.a * opacity, ..color };
    let x = (frame.x * scale).round();
    let y = (frame.y * scale + (frame.h - layout.height()) * scale / 2.0).round();
    with_atlas(|atlas| {
        for g in layout.glyphs() {
            match atlas.glyph(layout.font(), g.glyph, layout.px()) {
                Ok(Some(e)) => {
                    let (gx, gy) = (g.x + e.left as f32, g.y - e.top as f32);
                    let rect = [x + gx.round(), y + gy.round(), e.width as f32, e.height as f32];
                    quads.push(Quad::glyph(rect, e.uv, color));
                }
                Ok(None) => {}
                Err(_) => *atlas_full = true,
            }
        }
    });
}

/// Hash and bounding box of a node's quads; `None` if it drew nothing.
pub(super) fn summarize(quads: &[Quad]) -> Option<Drawn> {
    // The visible part of a quad: its rect, cut to its clip.
    let visible = |q: &Quad| {
        let [x, y, w, h] = q.rect;
        let c = q.clip;
        if c[2] > c[0] {
            [x.max(c[0]), y.max(c[1]), (x + w).min(c[2]), (y + h).min(c[3])]
        } else {
            [x, y, x + w, y + h]
        }
    };
    let [mut x0, mut y0, mut x1, mut y1] = visible(quads.first()?);
    let mut hasher = FxHasher::default();
    for q in quads {
        for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.data).chain(&q.clip)
        {
            v.to_bits().hash(&mut hasher);
        }
        (q.border_width.to_bits(), q.kind).hash(&mut hasher);
        let [qx0, qy0, qx1, qy1] = visible(q);
        x0 = x0.min(qx0);
        y0 = y0.min(qy0);
        x1 = x1.max(qx1);
        y1 = y1.max(qy1);
    }
    Some(Drawn { hash: hasher.finish(), bbox: [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)] })
}

pub(super) fn buffer_size(viewport: Size, scale: f64) -> Size {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Size::new(s(viewport.width), s(viewport.height))
}

/// The node's background quad in buffer pixels, edges snapped to whole
/// pixels so straight edges stay crisp at fractional scales.
fn make_quad(paint: &Paint, b: Bounds, opacity: f32, scale: f32) -> Option<Quad> {
    box_quad(paint, paint.background, paint.border_width, b, opacity, scale)
}

/// [`make_quad`] with the fill and border given separately, so they can be
/// drawn as two layers.
fn box_quad(
    paint: &Paint,
    background: Option<Rgba>,
    border_width: f32,
    b: Bounds,
    opacity: f32,
    scale: f32,
) -> Option<Quad> {
    let visible = background.is_some() || border_width > 0.0;
    if !visible || opacity <= 0.0 {
        return None;
    }
    let [x0, y0, x1, y1] = snap(b, scale)?;
    if let Some(filled) = paint.fillet {
        let color = background.unwrap_or(Rgba::TRANSPARENT);
        return Some(Quad::fillet(x0, y0, x1 - x0, y1 - y0, color, filled).with_opacity(opacity));
    }
    let quad = Quad::new(x0, y0, x1 - x0, y1 - y0, background.unwrap_or(Rgba::TRANSPARENT))
        .radii(paint.radius.map(|r| r * scale).to_array())
        .border(border_width * scale, paint.border_color)
        .with_opacity(opacity);
    Some(quad)
}

/// `b` in buffer pixels as `x0, y0, x1, y1`, edges on whole pixels.
/// `None` if nothing of it is left.
fn snap(b: Bounds, scale: f32) -> Option<[f32; 4]> {
    let x0 = (b.x * scale).round();
    let y0 = (b.y * scale).round();
    let x1 = ((b.x + b.w) * scale).round();
    let y1 = ((b.y + b.h) * scale).round();
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}
