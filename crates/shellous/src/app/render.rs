//! Drawing dirty surfaces after each loop iteration.

use shellous_gfx::{GfxError, Gpu, GpuSurface};
use shellous_reactive::batch;
use shellous_ui::{Damage, Ui};
use shellous_wayland::{Rect, Rgba, Size, SurfaceId, Wayland, WaylandError};

use super::shell::Slot;
use super::{Frame, Shell, State};
use crate::error::BoxError;
use crate::repaint::{DamageHistory, changed_rect};

/// What the last frame of a mounted view changed.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Changed {
    Nothing,
    /// The rects are in `Slot::damage`.
    Regions,
    Everything,
}

impl<D: 'static> State<D> {
    /// Runs after every loop iteration: draws each dirty surface that is not
    /// waiting for a frame callback.
    pub(super) fn render(&mut self) {
        self.sync_toggled();
        let Shell { slots, gpu, wayland, redraws, .. } = &mut self.shell;
        for id in redraws.borrow_mut().drain(..) {
            if let Some(slot) = slots.get_mut(id) {
                slot.dirty = true;
            }
        }

        for (id, slot) in slots.iter_mut() {
            let Some(surface) = wayland.surface(id) else { continue };
            if !slot.dirty || surface.frame_pending() {
                continue;
            }
            let Some(gpu_surface) = &slot.gpu else { continue };
            slot.dirty = false;

            let mut frame = Frame {
                id,
                gpu,
                surface: gpu_surface,
                size: surface.size(),
                scale: surface.preferred_scale(),
                animate: false,
            };
            let result = (|| -> Result<(), BoxError> {
                gpu.make_current(gpu_surface)?;
                let (size, scale) = (frame.size, frame.scale);
                let Slot { ui, damage, history, observer, opaque, .. } = slot;
                // `on_draw` paints over the whole buffer, so with it the view
                // must be drawn in full every time.
                let custom = self.on_draw.is_some();

                let mut changed = paint_view(
                    ui.as_mut(),
                    gpu,
                    gpu_surface,
                    (size, scale),
                    custom,
                    damage,
                    history,
                )?;

                if let Some(on_draw) = &mut self.on_draw {
                    // What `on_draw` reads is tracked: a change redraws. A
                    // failure is logged and the frame still presented, so
                    // the view's changes and the frame pacing are not lost.
                    if let Err(error) = observer.track(|| on_draw(&mut frame, &mut self.data)) {
                        tracing::error!(?id, %error, "on_draw failed");
                    }
                    changed = Changed::Everything;
                }

                if let Some(ui) = ui {
                    sync_regions(wayland, id, ui, opaque, size, custom)?;
                }

                // Running animations in the view, or `Frame::animate` from
                // `on_draw`, keep frames coming; nothing else does.
                let view_animating = ui.as_ref().is_some_and(Ui::is_animating);
                slot.animating = frame.animate || view_animating;
                // Only animations need the next frame. A static surface asks
                // for nothing, so the compositor never wakes us.
                if slot.animating {
                    wayland.request_frame(id)?;
                }
                // Presenting commits, sending the frame request too.
                match changed {
                    Changed::Regions => gpu.present_with_damage(gpu_surface, &slot.damage)?,
                    Changed::Everything => gpu.present(gpu_surface)?,
                    // A frame an animation moved by less than a pixel. A bare
                    // commit would not make the compositor repaint, so the frame
                    // callback the animation waits for would never come.
                    // Present the (drawn) buffer with a 1px damage instead.
                    Changed::Nothing if slot.animating => {
                        gpu.present_with_damage(gpu_surface, &[Rect::new(0, 0, 1, 1)])?;
                    }
                    Changed::Nothing => {}
                }

                // Layout may have moved nodes under a still pointer. Outside
                // any tracking: hover handlers write signals.
                if let Some(ui) = &mut slot.ui {
                    batch(|| ui.refresh_hover());
                    tracing::trace!(?id, stats = ?ui.stats(), "frame");
                }
                Ok(())
            })();
            if let Err(e) = result {
                tracing::error!(?id, error = %e, "drawing surface failed");
            }
        }

        self.free_dropped_images();

        // Handlers run while drawing (hover refresh, scrolling into view,
        // `on_visible`) may have changed a view after its frame was drawn,
        // or opened or closed a surface: come back for that without waiting
        // for the next event.
        if self.toggled.changed.get() || !self.shell.redraws.borrow().is_empty() {
            self.shell.signal.wakeup();
        }
    }

    /// Frees the GPU textures of images dropped since the last draw. Draws
    /// do this too, but a closed popup's images may be the last change for
    /// a long time: nothing else would draw.
    fn free_dropped_images(&self) {
        if !shellous_image::upload::has_freed() {
            return;
        }
        let Shell { slots, gpu, .. } = &self.shell;
        // The context is shared: any surface can make it current.
        let Some(surface) = slots.values().find_map(|slot| slot.gpu.as_ref()) else { return };
        if let Err(error) = gpu.free_dropped_images(surface) {
            tracing::warn!(%error, "freeing image textures failed");
        }
    }
}

/// Paints the mounted view, or clears a surface with nothing mounted, and
/// reports what changed. `custom`: `on_draw` paints over the view, so it is
/// drawn in full every frame. Partial damage is copied to `damage`.
///
/// Only what changed since the back buffer was last presented is repainted
/// (`EGL_EXT_buffer_age`), using the damage of recent frames in `history`.
///
/// The view keeps itself up to date through its own bindings: painting it
/// is not tracked.
fn paint_view(
    ui: Option<&mut Ui>,
    gpu: &Gpu,
    surface: &GpuSurface,
    (size, scale): (Size, f64),
    custom: bool,
    damage: &mut Vec<Rect>,
    history: &mut DamageHistory,
) -> Result<Changed, GfxError> {
    let everything = Rect::from_size(surface.size());
    let Some(ui) = ui else {
        // Nothing mounted: map the surface with a clear buffer.
        gpu.clear(surface, Rgba::TRANSPARENT)?;
        history.record(Some(everything), everything, true, false);
        return Ok(Changed::Everything);
    };
    let animating = ui.is_animating();
    ui.paint(size, scale, |quads, view_damage, atlas| {
        let changed = changed_rect(view_damage, everything);
        let region =
            history.region(changed, everything, custom, animating, || gpu.buffer_age(surface))?;
        match region {
            Some(region) => {
                let partial = region != everything;
                if partial {
                    gpu.set_scissor(surface, Some(region))?;
                }
                gpu.clear(surface, Rgba::TRANSPARENT)?;
                gpu.draw_quads(surface, quads, atlas)?;
                if partial {
                    gpu.set_scissor(surface, None)?;
                }
            }
            // Nothing to draw here, but the shared atlas texture still
            // needs the new glyphs.
            None if atlas.is_some() => gpu.draw_quads(surface, &[], atlas)?,
            None => {}
        }
        // Only frames that are presented swap buffers.
        history.record(changed, everything, custom, animating);
        Ok(match view_damage {
            Damage::None => Changed::Nothing,
            Damage::Full => Changed::Everything,
            Damage::Partial(rects) => {
                damage.clear();
                damage.extend_from_slice(rects);
                Changed::Regions
            }
        })
    })
}

/// Tells the compositor where the view is opaque (it may skip what is
/// behind) and where it takes input (clicks on transparent parts go through
/// to what is below). Sends only what changed. With `on_draw` (`custom`),
/// which may paint anywhere, nothing is opaque and everything takes input.
fn sync_regions(
    wayland: &Wayland,
    id: SurfaceId,
    ui: &mut Ui,
    opaque: &mut Option<(bool, Size)>,
    size: Size,
    custom: bool,
) -> Result<(), WaylandError> {
    let state = (ui.is_opaque() && !custom, size);
    if *opaque != Some(state) {
        let full = [Rect::from_size(size)];
        wayland.set_opaque_region(id, state.0.then_some(&full[..]))?;
        *opaque = Some(state);
    }
    if !custom && let Some(rects) = ui.input_region_changed() {
        wayland.set_input_region(id, Some(rects))?;
    }
    Ok(())
}
