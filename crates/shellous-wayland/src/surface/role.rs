use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup,
    xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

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

pub enum SurfaceRole {
    Toplevel {
        xdg_surface: XdgSurface,
        toplevel: XdgToplevel,
    },

    Popup {
        xdg_surface: XdgSurface,
        popup: XdgPopup,
    },

    Layer(ZwlrLayerSurfaceV1),

    Subsurface(WlSubsurface),
}
