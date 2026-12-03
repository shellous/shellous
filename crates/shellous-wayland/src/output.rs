//! Outputs (monitors): their public id and info, and tracking `wl_output`
//! events into [`WaylandEvent::OutputAdded`] / `OutputChanged`.

use std::collections::HashMap;

use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::error::WaylandError;
use crate::event::WaylandEvent;
use crate::state::WaylandState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputId(pub(crate) u32);

impl std::fmt::Display for OutputId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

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

impl Default for OutputInfo {
    fn default() -> Self {
        Self {
            name: None,
            description: None,
            position: None,
            physical_size: None,
            mode: None,
            scale: 1,
        }
    }
}

/// v4 adds `name` and `description`.
const MAX_OUTPUT_VERSION: u32 = 4;

#[derive(Default)]
pub(crate) struct OutputManager {
    outputs: HashMap<OutputId, Output>,
}

impl OutputManager {
    pub(crate) fn bind(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<WaylandState>,
    ) {
        let id = OutputId(name);
        let proxy = registry.bind::<WlOutput, _, _>(name, version.min(MAX_OUTPUT_VERSION), qh, id);
        if let Some(old) = self.outputs.insert(id, Output::new(proxy)) {
            old.release();
        }
    }

    /// Removes the output. Returns true if it had been announced to the app.
    pub(crate) fn remove(&mut self, id: OutputId) -> Option<bool> {
        let output = self.outputs.remove(&id)?;
        let announced = output.announced();
        output.release();
        Some(announced)
    }

    pub(crate) fn proxy(&self, id: OutputId) -> Option<&WlOutput> {
        self.outputs.get(&id).map(Output::proxy)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (OutputId, &OutputInfo)> {
        self.outputs.iter().filter_map(|(id, o)| Some((*id, o.info()?)))
    }

    fn handle_event(
        &mut self,
        id: OutputId,
        event: wl_output::Event,
    ) -> Option<OutputUpdate> {
        self.outputs.get_mut(&id)?.handle_event(event)
    }

    pub(crate) fn resolve(&self, id: Option<OutputId>) -> Result<Option<&WlOutput>, WaylandError> {
        id.map(|id| self.proxy(id)
            .ok_or(WaylandError::UnknownOutput(id)))
            .transpose()
    }
}

/// Result of a `wl_output.done`: the new info and whether it is the first.
struct OutputUpdate {
    info: OutputInfo,
    first: bool,
}

struct Output {
    proxy: WlOutput,
    current: OutputInfo,
    pending: OutputInfo,
    initialized: bool,
}

impl Output {
    fn new(proxy: WlOutput) -> Self {
        Self {
            proxy,
            current: OutputInfo::default(),
            pending: OutputInfo::default(),
            initialized: false,
        }
    }

    fn proxy(&self) -> &WlOutput {
        &self.proxy
    }

    fn info(&self) -> Option<&OutputInfo> {
        self.initialized.then_some(&self.current)
    }

    /// True once `OutputAdded` was emitted for this output.
    fn announced(&self) -> bool {
        self.initialized
    }

    fn handle_event(&mut self, event: wl_output::Event) -> Option<OutputUpdate> {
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

    fn release(self) {
        if self.proxy.version() >= 3 {
            self.proxy.release();
        }
    }
}

impl Dispatch<WlOutput, OutputId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        id: &OutputId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = *id;
        let Some(OutputUpdate { info, first }) = state.outputs_mut().handle_event(id, event) else {
            return;
        };
        state.push_event(if first {
            WaylandEvent::OutputAdded { id, info }
        } else {
            WaylandEvent::OutputChanged { id, info }
        });
    }
}
