use thiserror::Error;

#[derive(Debug, Error)]
pub enum GfxError {
    #[error("Failed to load libEGL: {0}")]
    LoadEgl(String),

    #[error("EGL call {call} failed: {source}")]
    Egl {
        call: &'static str,
        #[source]
        source: khronos_egl::Error,
    },

    #[error("No EGL config with RGBA8 and OpenGL ES 3 support")]
    NoConfig,

    #[error("Only Wayland display and window handles are supported")]
    UnsupportedPlatform,

    #[error("Window handle unavailable: {0}")]
    Handle(#[from] raw_window_handle::HandleError),

    #[error("Invalid surface size {width}x{height}: both sides must be non-zero")]
    InvalidSize { width: u32, height: u32 },

    #[error("Shader compile/link failed: {0}")]
    Shader(String),
}

/// Attaches the failing EGL function name to the error.
pub(crate) trait EglContext<T> {
    fn call(self, call: &'static str) -> Result<T, GfxError>;
}

impl<T> EglContext<T> for Result<T, khronos_egl::Error> {
    fn call(self, call: &'static str) -> Result<T, GfxError> {
        self.map_err(|source| GfxError::Egl { call, source })
    }
}
