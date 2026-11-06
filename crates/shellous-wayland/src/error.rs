use thiserror::Error;
use wayland_client::{ConnectError, DispatchError};
use wayland_client::globals::{BindError, GlobalError};

#[derive(Error, Debug)]
pub enum WaylandError {
    #[error("Failed to connect to the Wayland display server")]
    Connect(#[from] ConnectError),

    #[error("Failed to dispatch Wayland events")]
    Dispatch(#[from] DispatchError),

    #[error("Wayland event queue error")]
    Bind(#[from] BindError),

    #[error("Could not initialize the global list {0}")]
    Global(#[from] GlobalError),

    #[error("I/O error occurred: {0}")]
    Io(#[from] std::io::Error),

    #[error("Surface with ID {0:?} could not be found")]
    SurfaceNotFound(crate::surface::SurfaceId),

    #[error("Custom error: {0}")]
    Custom(String),
}
