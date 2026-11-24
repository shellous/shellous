use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1;

use crate::error::WaylandError;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardInteractivity {
    /// Never receives keyboard focus (bars, overlays).
    #[default]
    None,
    /// Grabs the keyboard while mapped (lockscreens, launchers).
    Exclusive,
    /// Focus on click, like a normal window. Needs layer-shell v4+.
    OnDemand,
}

impl KeyboardInteractivity {
    pub(crate) fn check(self, shell_version: u32) -> Result<(), WaylandError> {
        if self == Self::OnDemand && shell_version < 4 {
            return Err(WaylandError::ProtocolTooOld{
                protocol: "zwlr_layer_shell_v1 (on-demand keyboard)",
                required: 4,
                found: shell_version,
            });
        }
        Ok(())
    }

    pub(crate) fn to_wayland(self) -> zwlr_layer_surface_v1::KeyboardInteractivity {
        match self {
            Self::None      => zwlr_layer_surface_v1::KeyboardInteractivity::None,
            Self::Exclusive => zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
            Self::OnDemand => zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand,
        }
    }
}
