mod id;
mod config;
mod manager;
mod role;
mod state;

pub use id::SurfaceId;
pub use config::SurfaceConfig;
pub use manager::SurfaceManager;
pub use role::SurfaceRole;
use shellous_types::Size;
pub use state::SurfaceState;
use wayland_client::protocol::wl_surface::WlSurface;

pub struct WaylandSurface {
    surface: WlSurface,
    role: SurfaceRole,
    state: SurfaceState,
    size: Size,
    preferred_scale: f64,
}

impl WaylandSurface {
    pub fn new(
        surface: WlSurface,
        role: SurfaceRole,
        size: Size,
    ) -> Self {
        Self {
            surface,
            role,
            state: SurfaceState::default(),
            size,
            preferred_scale: 1.0,
        }
    }

    pub fn configure_layer(
        &mut self,
        serial: u32,
        width: u32,
        height: u32,
    ) {
        if let SurfaceRole::Layer(layer) = &self.role {
            layer.ack_configure(serial);

            // A zero dimension means the client chooses the given dimension
            if width != 0 {
                self.size.width = width;
            }

            if height != 0 {
                self.size.height = height;
            }

            self.state = SurfaceState::Configured;
        }
    }

    pub fn mark_closed(&mut self) {
        self.state = SurfaceState::Closed;
    }

    pub fn set_preferred_scale(&mut self, scale: u32) {
        self.preferred_scale = f64::from(scale) / 120.0;
    }

    pub fn preferred_scale(&self) -> f64 {
        self.preferred_scale
    }
}

// impl Drop for WaylandSurface {
//     fn drop(&mut self) {
//         match &self.role {
//             SurfaceRole::Layer(l) => l.destroy(),
//             SurfaceRole::Toplevel { toplevel, xdg_surface } => { toplevel.destroy(); xdg_surface.destroy(); }
//             SurfaceRole::Popup { popup, xdg_surface } => { popup.destroy(); xdg_surface.destroy(); }
//             SurfaceRole::Subsurface(s) => s.destroy(),
//         }
//         self.surface.destroy();
//     }
// }
