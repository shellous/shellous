use crate::{
    output::OutputInfo,
    surface::SurfaceId,
};

#[derive(Debug, Clone)]
pub enum WaylandEvent {
    // Outputs
    OutputAdded {
        id: u32,
        info: OutputInfo,
    },
    OutputChanged {
        id: u32,
        info: OutputInfo,
    },
    OutputRemoved {
        id: u32,
    },

    // Surfaces
    SurfaceConfigured {
        id: SurfaceId,
        width: u32,
        height: u32,
    },
    SurfaceCloseRequested {
        id: SurfaceId,
    },
    SurfaceFrameReady {
        id: SurfaceId,
    },
}
