use wayland_client::{Proxy, WEnum, protocol::wl_output::{self, WlOutput}};

use crate::output::{OutputInfo, OutputMode};

/// Result of a `wl_output.done`: the new info and whether it is the first.
pub(crate) struct OutputUpdate {
    pub(crate) info: OutputInfo,
    pub(crate) first: bool,
}

pub(crate) struct Output {
    proxy: WlOutput,
    current: OutputInfo,
    pending: OutputInfo,
    initialized: bool,
}

impl Output {
    pub(crate) fn new(proxy: WlOutput) -> Self {
        Self {
            proxy,
            current: OutputInfo::default(),
            pending: OutputInfo::default(),
            initialized: false,
        }
    }

    pub(crate) fn proxy(&self) -> &WlOutput {
        &self.proxy
    }

    pub(crate) fn info(&self) -> Option<&OutputInfo> {
        self.initialized.then_some(&self.current)
    }

    /// True once `OutputAdded` was emitted for this output.
    pub(crate) fn announced(&self) -> bool {
        self.initialized
    }

    pub(crate) fn handle_event(&mut self, event: wl_output::Event) -> Option<OutputUpdate> {
        match event {
            wl_output::Event::Geometry {
                x,
                y,
                physical_width,
                physical_height,
                ..
            } => {
                self.pending.position = Some((x, y));
                self.pending.physical_size =
                    Some((physical_width, physical_height));
            }

            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                if let WEnum::Value(flags) = flags
                    && flags.contains(wl_output::Mode::Current) {
                        self.pending.mode = Some(OutputMode {
                            width,
                            height,
                            refresh,
                        });
                    }
            }

            wl_output::Event::Scale { factor } => {
                self.pending.scale = factor;
            }

            wl_output::Event::Name { name } => {
                self.pending.name = Some(name);
            }

            wl_output::Event::Description { description } => {
                self.pending.description = Some(description);
            }

            wl_output::Event::Done
                if !self.initialized || self.current != self.pending => {
                    let first = !self.initialized;
                    self.current = self.pending.clone();
                    self.initialized = true;

                    return Some(OutputUpdate { info: self.current.clone(), first });
                }

            _ => {}
        }

        None
    }

    pub(crate) fn release(self) {
        if self.proxy.version() >= 3 {
            self.proxy.release();
        }
    }
}
