use slotmap::SlotMap;
use wayland_client::{QueueHandle, protocol::wl_surface::WlSurface};

use crate::surface::role::LayerRole;
use crate::{Surface, SurfaceConfig, SurfaceId, WaylandError};
use crate::{
    globals::Globals,
    output::OutputManager,
    state::WaylandState,
};
use crate::surface::{
    Extensions, SurfaceRole,
    role::XdgRole,
};


pub(crate) struct Ctx<'a> {
    pub(crate) globals: &'a Globals,
    pub(crate) outputs: &'a OutputManager,
    pub(crate) qh:      &'a QueueHandle<WaylandState>,
}

#[derive(Default)]
pub(crate) struct SurfaceManager {
    surfaces: SlotMap<SurfaceId, Surface>,
}

impl SurfaceManager {
    pub(crate) fn create(
        &mut self,
        ctx: &Ctx,
        config: SurfaceConfig
    ) -> Result<SurfaceId, WaylandError> {
        // The id is the wl_surface's user data, so input events can map back to it.
        let id = self.surfaces.insert_with_key(|id| {
            Surface::new(ctx.globals.compositor.create_surface(ctx.qh, id))
        });
        let wl_surface = self.surfaces[id].wl_surface().clone();

        self.surfaces[id].set_extensions(Extensions::attach(ctx, &wl_surface, id));

        match self.assign_role(ctx, id, &wl_surface, config) {
            Ok(role) => { self.surfaces[id].assign_role(role); Ok(id) }
            Err(e) => {
                if let Some(s) = self.surfaces.remove(id) { s.destroy(); }
                Err(e)
            }
        }
    }

    fn assign_role(
        &self,
        ctx: &Ctx,
        id: SurfaceId,
        wl: &WlSurface,
        config: SurfaceConfig
    ) -> Result<SurfaceRole, WaylandError> {
        match config {
            SurfaceConfig::Layer(c)    => LayerRole::create(ctx, wl, id, c),
            SurfaceConfig::Toplevel(c) => XdgRole::toplevel(ctx, wl, id, c),
            // SurfaceConfig::Popup(c)      => XdgRole::popup(ctx, &self.surfaces, wl, id, c),
            // SurfaceConfig::Subsurface(c) => SubsurfaceRole::create(ctx, &self.surfaces, wl, id, c),
        }
    }

    pub(crate) fn get(&self, id: SurfaceId) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    pub(crate) fn get_mut(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        self.surfaces.get_mut(id)
    }

    pub(crate) fn remove(&mut self, id: SurfaceId) -> Option<Surface> {
        self.surfaces.remove(id)
    }
}
