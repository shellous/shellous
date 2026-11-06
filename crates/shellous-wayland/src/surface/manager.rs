use slotmap::SlotMap;

use crate::surface::{SurfaceId, WaylandSurface};

#[derive(Default)]
pub struct SurfaceManager {
    surfaces: SlotMap<SurfaceId, WaylandSurface>,
}

impl SurfaceManager {
    pub fn new() -> Self {
        Self { surfaces: SlotMap::with_key() }
    }

    pub fn insert(&mut self, surface: WaylandSurface) -> SurfaceId {
        self.surfaces.insert(surface)
    }

    pub fn get(&self, id: SurfaceId) -> Option<&WaylandSurface> {
        self.surfaces.get(id)
    }

    pub fn get_mut(&mut self, id: SurfaceId) -> Option<&mut WaylandSurface> {
        self.surfaces.get_mut(id)
    }

    pub fn configure_layer(&mut self, id: SurfaceId, serial: u32, width: u32, height: u32) -> bool {
        match self.surfaces.get_mut(id) {
            Some(surface) => {
                surface.configure_layer(serial, width, height);
                true
            }
            None => false,
        }
    }

    pub fn close(&mut self, id: SurfaceId) -> bool {
        match self.surfaces.get_mut(id) {
            Some(surface) => {
                surface.mark_closed();
                true
            }
            None => false,
        }
    }
}
