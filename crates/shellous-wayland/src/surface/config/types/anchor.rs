use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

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
