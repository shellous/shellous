/// Lowest level common configuration that applies to all surfaces
#[derive(Default)]
pub(crate) struct Configure {
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
}

impl Configure {
    pub(crate) fn from_wire(w: impl TryInto<u32>, h: impl TryInto<u32>) -> Self {
        let nz = |v: Option<u32>| v.filter(|&v| v > 0);
        Self { width: nz(w.try_into().ok()), height: nz(h.try_into().ok()) }
    }
}

#[cfg(test)]
mod tests {
    use super::Configure;

    #[test]
    fn zero_means_client_decides() {
        let c = Configure::from_wire(0u32, 600u32);
        assert_eq!((c.width, c.height), (None, Some(600)));
    }

    #[test]
    fn negative_xdg_sizes_are_ignored() {
        let c = Configure::from_wire(-1i32, 480i32);
        assert_eq!((c.width, c.height), (None, Some(480)));
    }
}
