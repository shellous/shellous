#[derive(Default)]
pub enum SurfaceState {
    #[default]
    Unconfigured,
    AwaitingConfigure,
    Configured,
    Closed,
}
