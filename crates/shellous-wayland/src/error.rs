use thiserror::Error;
use wayland_client::globals::{BindError, GlobalError};
use wayland_client::{ConnectError, DispatchError};

use crate::output::OutputId;
use crate::surface::SurfaceId;

#[derive(Debug, Error)]
pub enum WaylandError {
    #[error("Failed to connect to the Wayland display server: {0}")]
    Connect(#[from] ConnectError),

    #[error("Failed to dispatch Wayland events: {0}")]
    Dispatch(#[from] DispatchError),

    #[error("Failed to bind a Wayland global: {0}")]
    Bind(#[from] BindError),

    #[error("Failed to initialize the Wayland global list: {0}")]
    Global(#[from] GlobalError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Surface {0:?} does not exist")]
    SurfaceNotFound(SurfaceId),

    #[error("Required Wayland protocol '{0}' is unavailable")]
    UnsupportedProtocol(&'static str),

    #[error("Protocol '{protocol}' v{found} is too old (need v{required})")]
    ProtocolTooOld { protocol: &'static str, required: u32, found: u32 },

    #[error("Unknown output '{0}' was never seen on the registry")]
    UnknownOutput(OutputId),

    #[error("Wayland backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("Invalid {field} ({value}) for {role} surface: {reason}")]
    InvalidSurfaceConfig {
        role: &'static str,
        field: &'static str,
        value: String,
        reason: &'static str,
    },
}
