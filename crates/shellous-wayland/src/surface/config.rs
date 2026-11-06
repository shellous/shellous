use shellous_types::Size;
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::Anchor,
};

pub struct SurfaceConfig {
    pub namespace: String,
    pub layer: Layer,
    pub anchor: Anchor,
    pub size: Size,
    pub exclusive_zone: i32,
}
