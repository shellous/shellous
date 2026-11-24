#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceState {
    /// Created but only client side
    #[default]
    Unconfigured,
    /// Created and communicated to compositor
    AwaitingConfigure,
    /// Created, communicated to compositor, and accepted
    Configured,
    /// Compositor is no longer showing the surface and it should be destroyed
    Closed,
}
