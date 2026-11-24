mod layer;
mod toplevel;
mod types;

pub use layer::{
    LayerConfig,
    LayerConfigBuilder
};
pub use toplevel::{ToplevelConfig, ToplevelConfigBuilder};
pub use types::{
    KeyboardInteractivity,
    Layer,
    LayerAnchor,
};

pub enum SurfaceConfig {
    Layer(LayerConfig),
    Toplevel(ToplevelConfig),
    // Popup(PopupConfig),
}

impl SurfaceConfig {
    pub(crate) fn role_name(&self) -> &'static str {
        match self {
            Self::Layer(_)    => "layer",
            Self::Toplevel(_) => "toplevel",
        }
    }
}

impl From<LayerConfig> for SurfaceConfig {
    fn from(c: LayerConfig) -> Self {
        Self::Layer(c)
    }
}

impl From<ToplevelConfig> for SurfaceConfig {
    fn from(c: ToplevelConfig) -> Self {
        Self::Toplevel(c)
    }
}
