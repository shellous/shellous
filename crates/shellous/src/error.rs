use thiserror::Error;

/// Errors from setting up or running a shell.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Wayland(#[from] shellous_wayland::WaylandError),

    #[error(transparent)]
    Gfx(#[from] shellous_gfx::GfxError),

    #[error("event loop: {0}")]
    Loop(#[from] calloop::Error),

    /// A service could not start (see [`App::service`](crate::App::service)).
    #[error("{name} service: {source}")]
    Service { name: &'static str, source: BoxError },

    #[error("surface {0:?} does not exist")]
    SurfaceNotFound(shellous_wayland::SurfaceId),
}

/// Error type for user callbacks: anything goes, it is logged.
pub type BoxError = Box<dyn std::error::Error>;
