//! What a surface is created with: [`SurfaceConfig`], the layer-shell and
//! toplevel configs with their builders, and the layer-shell value types.

use shellous_types::Size;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer as WlLayer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, Anchor};

use crate::error::WaylandError;
use crate::output::OutputId;

pub enum SurfaceConfig {
    Layer(LayerConfig),
    Toplevel(ToplevelConfig),
    // TODO: popups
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

/// Anything a surface can be created from: a config, or a builder that is
/// validated on the way.
pub trait IntoSurfaceConfig {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError>;
}

impl IntoSurfaceConfig for SurfaceConfig {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError> {
        Ok(self)
    }
}

impl IntoSurfaceConfig for LayerConfig {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError> {
        Ok(self.into())
    }
}

impl IntoSurfaceConfig for ToplevelConfig {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError> {
        Ok(self.into())
    }
}

impl IntoSurfaceConfig for LayerConfigBuilder {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError> {
        Ok(self.build()?.into())
    }
}

impl IntoSurfaceConfig for ToplevelConfigBuilder {
    fn into_surface_config(self) -> Result<SurfaceConfig, WaylandError> {
        Ok(self.build()?.into())
    }
}

// Layer surfaces (zwlr_layer_shell_v1): bars, panels, overlays.

pub struct LayerConfig {
    pub(crate) namespace: String,
    pub(crate) layer: Layer,
    pub(crate) anchor: LayerAnchor,
    pub(crate) size: Size,
    pub(crate) margin: Margin,
    pub(crate) exclusive_zone: i32,
    pub(crate) keyboard_interactivity: KeyboardInteractivity,
    pub(crate) output: Option<OutputId>,
}

pub struct LayerConfigBuilder(LayerConfig);

impl LayerConfig {
    pub fn builder(namespace: impl Into<String>) -> LayerConfigBuilder {
        LayerConfigBuilder(LayerConfig {
            namespace: namespace.into(),
            layer: Layer::Top,
            anchor: LayerAnchor::NONE,
            size: Size::ZERO,
            margin: Margin::default(),
            exclusive_zone: 0,
            keyboard_interactivity: KeyboardInteractivity::None,
            output: None,
        })
    }

    fn validate(&self) -> Result<(), WaylandError> {
        if self.size.width == 0 && !self.anchor.contains(LayerAnchor::HORIZONTAL) {
            return Err(WaylandError::InvalidSurfaceConfig {
                role: "layer",
                field: "width",
                value: "0".into(),
                reason: "zero width requires anchoring to both left and right",
            });
        }

        if self.size.height == 0 && !self.anchor.contains(LayerAnchor::VERTICAL) {
            return Err(WaylandError::InvalidSurfaceConfig {
                role: "layer",
                field: "height",
                value: "0".into(),
                reason: "zero height requires anchoring to both top and bottom",
            });
        }

        Ok(())
    }
}

impl LayerConfigBuilder {
    pub fn layer(mut self, layer: Layer)                 -> Self { self.0.layer = layer; self }
    pub fn anchor(mut self, anchor: LayerAnchor)         -> Self { self.0.anchor = anchor; self }
    pub fn size(mut self, size: Size)                    -> Self { self.0.size = size; self }
    pub fn margin(mut self, margin: Margin)              -> Self { self.0.margin = margin; self }
    pub fn exclusive_zone(mut self, exclusive_zone: i32) -> Self { self.0.exclusive_zone = exclusive_zone; self }
    pub fn keyboard_interactivity(mut self, keyboard: KeyboardInteractivity) -> Self { self.0.keyboard_interactivity = keyboard; self }
    pub fn output(mut self, output: Option<OutputId>)    -> Self { self.0.output = output; self }

    pub fn build(self) -> Result<LayerConfig, WaylandError> {
        self.0.validate()?;
        Ok(self.0)
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerAnchor(Anchor);

impl LayerAnchor {
    pub const NONE:   Self = Self(Anchor::empty());

    pub const TOP:    Self = Self(Anchor::Top);
    pub const BOTTOM: Self = Self(Anchor::Bottom);
    pub const LEFT:   Self = Self(Anchor::Left);
    pub const RIGHT:  Self = Self(Anchor::Right);

    pub const HORIZONTAL: Self = Self(Anchor::Left.union(Anchor::Right));
    pub const VERTICAL:   Self = Self(Anchor::Top.union(Anchor::Bottom));

    pub fn contains(self, other: Self) -> bool {
        self.0.contains(other.0)
    }

    pub(crate) fn to_wayland(self) -> Anchor {
        self.0
    }
}

impl std::ops::BitOr for LayerAnchor {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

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

/// Margins applied outside an anchored layer surface.
///
/// Positive values move the surface inward from the anchor edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margin {
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
    pub(crate) left: i32,
}

impl Margin {
    pub fn new(top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self { top, right, bottom, left }
    }

    /// The same margin on all four sides.
    pub fn uniform(value: i32) -> Self {
        Self::new(value, value, value, value)
    }
}

// Toplevels (xdg_toplevel): normal windows.

pub struct ToplevelConfig {
    pub(crate) title: String,
    pub(crate) app_id: String,
    pub(crate) min_size: Option<(i32, i32)>,
    pub(crate) max_size: Option<(i32, i32)>,
}

pub struct ToplevelConfigBuilder(ToplevelConfig);

impl ToplevelConfig {
    pub fn builder() -> ToplevelConfigBuilder {
        ToplevelConfigBuilder(Self {
            title: String::new(),
            app_id: String::new(),
            min_size: None,
            max_size: None,
        })
    }

    fn validate(&self) -> Result<(), WaylandError> {
        if let Some(size) = self.min_size
            && (size.0 < 0 || size.1 < 0) {
                return Err(WaylandError::InvalidSurfaceConfig {
                    role: "toplevel",
                    field: "min_size",
                    value: format!("({}, {})", size.0, size.1),
                    reason: "min size can not be negative",
                });
            }

        if let Some(size) = self.max_size
            && (size.0 < 0 || size.1 < 0) {
                return Err(WaylandError::InvalidSurfaceConfig {
                    role: "toplevel",
                    field: "max_size",
                    value: format!("({}, {})", size.0, size.1),
                    reason: "max size can not be negative",
                });
            }

        Ok(())
    }
}

impl ToplevelConfigBuilder {
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.0.title = title.into();
        self
    }

    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.0.app_id = app_id.into();
        self
    }

    pub fn min_size(mut self, width: i32, height: i32) -> Self {
        self.0.min_size = Some((width, height));
        self
    }

    pub fn max_size(mut self, width: i32, height: i32) -> Self {
        self.0.max_size = Some((width, height));
        self
    }

    pub fn build(self) -> Result<ToplevelConfig, WaylandError> {
        self.0.validate()?;
        Ok(self.0)
    }
}

#[cfg(test)]
mod tests {
    use shellous_types::Size;

    use super::{LayerAnchor, LayerConfig};

    #[test]
    fn zero_height_needs_vertical_anchor() {
        let bad = LayerConfig::builder("test")
            .anchor(LayerAnchor::TOP)
            .size(Size::new(300, 0))
            .build();
        assert!(bad.is_err());

        let ok = LayerConfig::builder("test")
            .anchor(LayerAnchor::TOP | LayerAnchor::BOTTOM)
            .size(Size::new(300, 0))
            .build();
        assert!(ok.is_ok());
    }
}
