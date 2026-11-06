use std::collections::HashMap;

use wayland_client::{WEnum, protocol::wl_output::{self, WlOutput}};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputId(pub(crate) u32);

#[derive(Debug, Clone, PartialEq)]
pub struct OutputMode {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    pub name: Option<String>,
    pub description: Option<String>,
    pub position: Option<(i32, i32)>,
    pub physical_size: Option<(i32, i32)>,
    pub mode: Option<OutputMode>,
    pub scale: i32,
}

pub struct Output {
    proxy: WlOutput,
    current: OutputInfo,
    pending: OutputInfo,
    initialized: bool,
}

#[derive(Default)]
pub struct OutputManager {
    outputs: HashMap<u32, Output>,
}

impl OutputManager {
    pub fn handle_event(
        &mut self,
        id: u32,
        event: wl_output::Event,
    ) -> Option<OutputInfo> {
        let output = self.outputs.get_mut(&id)?;

        match event {
            wl_output::Event::Geometry {
                x,
                y,
                physical_width,
                physical_height,
                ..
            } => {
                output.pending.position = Some((x, y));
                output.pending.physical_size =
                    Some((physical_width, physical_height));
            }

            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                if let WEnum::Value(flags) = flags {
                    if flags.contains(wl_output::Mode::Current) {
                        output.pending.mode = Some(OutputMode {
                            width,
                            height,
                            refresh,
                        });
                    }
                }
            }

            wl_output::Event::Scale { factor } => {
                output.pending.scale = factor;
            }

            wl_output::Event::Name { name } => {
                output.pending.name = Some(name);
            }

            wl_output::Event::Description { description } => {
                output.pending.description = Some(description);
            }

            wl_output::Event::Done => {
                if !output.initialized || output.current != output.pending {
                    output.current = output.pending.clone();
                    output.initialized = true;

                    return Some(output.current.clone());
                }
            }

            _ => {}
        }

        None
    }
}
