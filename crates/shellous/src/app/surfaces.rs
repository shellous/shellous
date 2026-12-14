//! Surfaces the app manages itself: one per output (`App::per_output`),
//! and ones that exist while a signal is true (`App::surface_when`).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use shellous_reactive::{Signal, batch, signal};
use shellous_wayland::{LayerConfigBuilder, OutputId, OutputInfo, SurfaceId, WaylandEvent};

use super::{ConfigFn, MountFn, MountViewFn, Shell, State};
use crate::error::Error;

/// Surfaces created by [`App::per_output`](super::App::per_output).
pub(super) struct PerOutput {
    pub(super) config: Box<dyn Fn(&OutputInfo) -> LayerConfigBuilder>,
    pub(super) mount: MountFn,
    pub(super) surfaces: HashMap<OutputId, (SurfaceId, Signal<OutputInfo>)>,
}

impl PerOutput {
    /// Creates, updates or destroys this set's surface for the output an
    /// event is about.
    fn handle(&mut self, shell: &mut Shell, event: &WaylandEvent) -> Result<(), Error> {
        let closed = match event {
            WaylandEvent::OutputAdded { id, info } => {
                let config = (self.config)(info).output(Some(*id)).build()?;
                let surface = shell.create_surface(config)?;
                // Not owned by any scope: disposed when the output goes.
                let info_signal = signal(info.clone());
                if let Err(error) = (self.mount)(shell, surface, info_signal.read_only()) {
                    info_signal.dispose();
                    shell.destroy_surface(surface)?;
                    return Err(error);
                }
                self.surfaces.insert(*id, (surface, info_signal));
                None
            }
            WaylandEvent::OutputChanged { id, info } => {
                if let Some((_, info_signal)) = self.surfaces.get(id) {
                    info_signal.set_if_changed(info.clone());
                }
                None
            }
            WaylandEvent::OutputRemoved { id } => Some(*id),
            WaylandEvent::SurfaceCloseRequested { id } => self
                .surfaces
                .iter()
                .find(|(_, (surface, _))| surface == id)
                .map(|(output, _)| *output),
            _ => None,
        };
        if let Some((surface, info_signal)) =
            closed.and_then(|output| self.surfaces.remove(&output))
        {
            shell.destroy_surface(surface)?;
            info_signal.dispose();
        }
        Ok(())
    }
}

/// Surfaces created by [`App::surface_when`](super::App::surface_when): each exists while its signal
/// is true.
#[derive(Default)]
pub(super) struct Toggled {
    pub(super) entries: Vec<ToggledSurface>,
    /// Set when an `open` signal changed: the entries need syncing. Signal
    /// subscriptions run inside reactive flushes, where the shell cannot be
    /// borrowed, so they only raise this.
    pub(super) changed: Rc<Cell<bool>>,
}

pub(super) struct ToggledSurface {
    pub(super) open: Signal<bool>,
    pub(super) config: ConfigFn,
    pub(super) mount: MountViewFn,
    pub(super) surface: Option<SurfaceId>,
}

impl ToggledSurface {
    fn create(&self, shell: &mut Shell) -> Result<SurfaceId, Error> {
        let id = shell.create_surface((self.config)()?)?;
        if let Err(error) = (self.mount)(shell, id) {
            shell.destroy_surface(id)?;
            return Err(error);
        }
        Ok(id)
    }
}

impl<D: 'static> State<D> {
    /// Keeps one surface per output for each [`App::per_output`](super::App::per_output) set.
    pub(super) fn handle_per_output(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        let Self { shell, per_output, .. } = self;
        // Every set sees the event, even if an earlier one failed.
        let mut first_error = None;
        for set in per_output {
            if let Err(error) = set.handle(shell, event) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// A [`App::surface_when`](super::App::surface_when) surface the compositor closed (its output
    /// went away, for one): destroyed, and its signal set to false so the
    /// shell's state says so. Setting it to true again opens a new one.
    pub(super) fn handle_toggled_close(&mut self, event: &WaylandEvent) -> Result<(), Error> {
        let WaylandEvent::SurfaceCloseRequested { id } = event else { return Ok(()) };
        let Some(entry) = self.toggled.entries.iter_mut().find(|e| e.surface == Some(*id)) else {
            return Ok(());
        };
        entry.surface = None;
        if entry.open.is_alive() {
            entry.open.set(false);
        }
        self.shell.destroy_surface(*id)
    }

    /// Creates the [`App::surface_when`](super::App::surface_when) surfaces whose signal turned true
    /// and destroys those whose signal turned false. Runs between loop
    /// iterations, outside any handler, so a view can close its own surface.
    pub(super) fn sync_toggled(&mut self) {
        if !self.toggled.changed.replace(false) {
            return;
        }
        let mut failed = Vec::new();
        for entry in &mut self.toggled.entries {
            // A disposed signal counts as closed.
            let open = entry.open.is_alive() && entry.open.get_untracked();
            match (open, entry.surface) {
                (true, None) => match entry.create(&mut self.shell) {
                    Ok(id) => entry.surface = Some(id),
                    Err(error) => {
                        tracing::error!(%error, "cannot open surface");
                        failed.push(entry.open);
                    }
                },
                (false, Some(id)) => {
                    entry.surface = None;
                    if let Err(error) = self.shell.destroy_surface(id) {
                        tracing::error!(?id, %error, "cannot close surface");
                    }
                }
                _ => {}
            }
        }
        // What could not open is reported closed. Syncing again finds
        // nothing to do.
        batch(|| failed.iter().for_each(|open| open.set(false)));
    }
}
