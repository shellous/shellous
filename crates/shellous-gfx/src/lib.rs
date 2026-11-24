//! GPU rendering for shellous: EGL + OpenGL ES 3.0 on Wayland surfaces.
//!
//! One [`Gpu`] (EGL display + context) serves every [`GpuSurface`].

mod error;
pub mod gl;
mod gpu;
mod vendor;

pub use error::GfxError;
pub use gpu::{Gpu, GpuOptions, GpuSurface};
pub use shellous_types::{Rect, Rgba, Size};
