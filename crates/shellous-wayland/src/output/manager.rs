use std::collections::HashMap;

use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::WlRegistry;

use crate::event::WaylandEvent;
use crate::output::output::OutputUpdate;
use crate::state::WaylandState;
use crate::{WaylandError, output::{OutputId, OutputInfo, Output}};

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
