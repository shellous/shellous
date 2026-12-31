//! Editing a node's props.

use shellous_image::{Fit, Image};
use shellous_text::Font;
use shellous_types::{CursorShape, Rgba};

use super::input::input_props;
use super::{Content, ImageContent, NodeId, Paint, Text, Tree};
use crate::style::LayoutStyle;

impl Tree {
    /// Edits a node's layout props. Returns true if they changed.
    pub(crate) fn update_layout(
        &mut self,
        id: NodeId,
        edit: impl FnOnce(&mut LayoutStyle),
    ) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut style = node.style;
        edit(&mut style);
        if style == node.style {
            return false;
        }
        node.style = style;
        self.mark_layout(id);
        self.wake(was_clean);
        true
    }

    /// Edits a node's paint props. Returns true if they changed.
    pub(crate) fn update_paint(&mut self, id: NodeId, edit: impl FnOnce(&mut Paint)) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut paint = node.paint.clone();
        edit(&mut paint);
        if paint == node.paint {
            return false;
        }
        self.input_dirty |= input_props(&paint) != input_props(&node.paint);
        node.paint = paint;
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    fn text_mut(&mut self, id: NodeId) -> Option<&mut Text> {
        match self.nodes.get_mut(id).map(|n| &mut n.content) {
            Some(Content::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// Changes what a text node shows. Relayouts it if it changed.
    pub(crate) fn set_text(&mut self, id: NodeId, content: String) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.content != content;
            t.content = content;
            changed
        })
    }

    pub(crate) fn set_font(&mut self, id: NodeId, font: Font) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.font.as_ref() != Some(&font);
            t.font = Some(font);
            changed
        })
    }

    pub(crate) fn set_font_size(&mut self, id: NodeId, size: f32) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.size != size;
            t.size = size;
            changed
        })
    }

    /// Applies an edit that changes a text's glyphs; `edit` reports whether
    /// it changed anything. Compared in place: nothing is cloned.
    fn edit_text_shape(&mut self, id: NodeId, edit: impl FnOnce(&mut Text) -> bool) -> bool {
        let was_clean = self.is_clean();
        let Some(text) = self.text_mut(id) else { return false };
        if !edit(text) {
            return false;
        }
        text.layout = None;
        self.mark_layout(id);
        self.wake(was_clean);
        true
    }

    fn image_mut(&mut self, id: NodeId) -> Option<&mut ImageContent> {
        match self.nodes.get_mut(id).map(|n| &mut n.content) {
            Some(Content::Image(image)) => Some(image),
            _ => None,
        }
    }

    /// Changes what an image node shows. Repaints only, unless the new
    /// image's size differs: then it is measured again too.
    pub(crate) fn set_image(&mut self, id: NodeId, image: Option<Image>) -> bool {
        let was_clean = self.is_clean();
        let Some(content) = self.image_mut(id) else { return false };
        if content.image == image {
            return false;
        }
        let resized = content.image.as_ref().map(Image::size) != image.as_ref().map(Image::size);
        content.image = image;
        if resized {
            self.mark_layout(id);
        } else {
            self.queue_patch(id);
        }
        self.wake(was_clean);
        true
    }

    /// How an image fills its box: repaints only.
    pub(crate) fn set_fit(&mut self, id: NodeId, fit: Fit) -> bool {
        let was_clean = self.is_clean();
        let Some(content) = self.image_mut(id) else { return false };
        if content.fit == fit {
            return false;
        }
        content.fit = fit;
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    /// The pointer cursor over this node: nothing to repaint.
    pub(crate) fn set_cursor(&mut self, id: NodeId, cursor: CursorShape) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        if node.cursor == Some(cursor) {
            return false;
        }
        node.cursor = Some(cursor);
        // self.cursor_changes += 1;
        self.wake(was_clean);
        true
    }

    /// Text color: repaints only.
    pub(crate) fn set_text_color(&mut self, id: NodeId, color: Rgba) -> bool {
        let was_clean = self.is_clean();
        let Some(text) = self.text_mut(id) else { return false };
        if text.color == color {
            return false;
        }
        text.color = color;
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    /// Whether `id`'s nearest scrolling ancestor keeps it in view. Turning
    /// it on scrolls there on the next frame, after layout.
    pub(crate) fn set_reveal(&mut self, id: NodeId, reveal: bool) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        if node.reveal == reveal {
            return false;
        }
        node.reveal = reveal;
        if reveal {
            // Nothing else may be dirty: the pending reveal alone makes the
            // tree unclean, so a frame is prepared for it.
            self.reveal_pending.push(id);
            self.wake(was_clean);
        }
        true
    }
}
