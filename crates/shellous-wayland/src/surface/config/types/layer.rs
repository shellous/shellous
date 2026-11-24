use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer as WlLayer;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layer {
    Background,
    Bottom,
    #[default]
    Top,
    Overlay,
}

impl Layer {
    pub(crate) fn into_wayland(self) -> WlLayer {
        match self {
            Layer::Background => WlLayer::Background,
            Layer::Bottom     => WlLayer::Bottom,
            Layer::Top        => WlLayer::Top,
            Layer::Overlay    => WlLayer::Overlay,
        }
    }
}
