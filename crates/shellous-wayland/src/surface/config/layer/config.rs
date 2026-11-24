use shellous_types::Size;

use crate::error::WaylandError;
use crate::output::OutputId;
use crate::surface::Margin;
use crate::surface::config::types::{KeyboardInteractivity, Layer, LayerAnchor};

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
            size: Size::new(0, 0),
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

#[cfg(test)]
mod tests {
    use shellous_types::Size;

    use crate::{LayerAnchor, LayerConfig};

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
