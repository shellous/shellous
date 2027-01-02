//! Partial repaint by buffer age.
//!
//! A swapchain hands back buffers that hold an older frame: the one
//! presented `age` frames ago (`EGL_EXT_buffer_age`). Repainting what
//! changed in this frame and in the `age - 1` frames before it brings that
//! buffer up to date; everything else in it is already right. Without a
//! known age, or with too little history, the whole buffer is drawn.

use shellous_ui::Damage;
use shellous_wayland::Rect;

/// Frames of damage kept: more than any swapchain keeps buffers.
pub(crate) const DAMAGE_HISTORY: usize = 4;

/// What one surface's last presented frames changed.
#[derive(Debug, Default)]
pub(crate) struct DamageHistory {
    /// Newest first; `None`: a frame that changed nothing.
    frames: Vec<Option<Rect>>,
}

/// What a view frame changed, as one rect in buffer pixels (`everything` is
/// the whole buffer). `None`: nothing.
pub(crate) fn changed_rect(damage: Damage<'_>, everything: Rect) -> Option<Rect> {
    match damage {
        Damage::None => None,
        Damage::Full => Some(everything),
        Damage::Partial(rects) => rects.iter().copied().reduce(Rect::union),
    }
}

impl DamageHistory {
    /// Whether this frame is presented: it changed something, it must be
    /// drawn in full (`full`), or an animation needs the frame callback.
    pub(crate) fn presents(changed: Option<Rect>, full: bool, animating: bool) -> bool {
        full || changed.is_some() || animating
    }

    /// What to repaint in the back buffer for a frame that changed
    /// `changed`: `None` for nothing. `full`: draw everything regardless.
    /// `age` is asked only when it matters (0: unknown contents).
    pub(crate) fn region<E>(
        &self,
        changed: Option<Rect>,
        everything: Rect,
        full: bool,
        animating: bool,
        age: impl FnOnce() -> Result<u32, E>,
    ) -> Result<Option<Rect>, E> {
        if !Self::presents(changed, full, animating) {
            // Not presented: the back buffer is not shown, nothing to draw.
            return Ok(None);
        }
        if full {
            return Ok(Some(everything));
        }
        let age = age()? as usize;
        Ok(if (1..=self.frames.len() + 1).contains(&age) {
            // The buffer holds the frame `age` frames ago: repaint what
            // changed since then, no more. A frame presented with nothing
            // drawn (an animation that moved less than a pixel) stays so.
            self.frames[..age - 1].iter().fold(changed, |acc, r| union_opt(acc, *r))
        } else {
            // Unknown contents, or older than the history.
            Some(everything)
        })
    }

    /// Notes the frame just drawn, if it is presented (see
    /// [`DamageHistory::presents`]). Returns whether it is.
    pub(crate) fn record(
        &mut self,
        changed: Option<Rect>,
        everything: Rect,
        full: bool,
        animating: bool,
    ) -> bool {
        if !Self::presents(changed, full, animating) {
            return false;
        }
        self.frames.insert(0, if full { Some(everything) } else { changed });
        self.frames.truncate(DAMAGE_HISTORY);
        true
    }
}

fn union_opt(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests;
