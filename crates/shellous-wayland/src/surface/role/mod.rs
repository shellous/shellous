mod layer;
// TODO: mod toplevel;
mod xdg;

pub(crate) use layer::LayerRole;
pub(crate) use xdg::XdgRole;

use crate::SurfaceState;

// `XdgSurface` is a generic surface specified by xdg-shell
// which requires a more specific role to be assigned (XdgToplevel / XdgPopup)
//     `XdgTopLevel` is a normal application window
//     `XdgPopup` short-lived, temporary surface for things like context menus / dropdowns
//
// `ZwlrLayerSurfaceV1` wlroots protocol extension to wayland that defines a
// surface assigned to one of four z-depth layers
//
// `WlSubsurface` a surface that lives inside another, useful for playback videos
// or windows that have a frequently updating smaller region

pub(crate) enum SurfaceRole {
    Unassigned,
    Layer(LayerRole),
    Xdg(XdgRole), // TopLevel and Popup share this
}

impl SurfaceRole {
    pub(crate) fn initial_state(&self) -> SurfaceState {
        match self {
            Self::Unassigned => SurfaceState::Unconfigured,
            Self::Layer(_) | Self::Xdg(_) => SurfaceState::AwaitingConfigure,
        }
    }

    pub(crate) fn destroy(self) {
        match self {
            Self::Unassigned      => {}
            Self::Layer(r)        => r.destroy(),
            Self::Xdg(r)          => r.destroy(),
        }
    }

    pub(crate) fn as_xdg_mut(&mut self) -> Option<&mut XdgRole> {
        if let Self::Xdg(r) = self { Some(r) } else { None }
    }
}
