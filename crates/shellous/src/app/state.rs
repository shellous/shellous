//! What the event loop owns, and dispatching Wayland events to it.

use calloop::LoopHandle;
use shellous_reactive::batch;

use super::keys::KeyRepeat;
use super::surfaces::{PerOutput, Toggled};
use super::{DrawFn, EventFn, Shell};
use crate::action::Actions;

pub(super) struct State<D: 'static> {
    pub(super) shell: Shell,
    pub(super) data: D,
    pub(super) on_event: Option<EventFn<D>>,
    pub(super) on_draw: Option<DrawFn<D>>,
    pub(super) per_output: Vec<PerOutput>,
    pub(super) toggled: Toggled,
    pub(super) actions: Actions,
    /// For timers the state starts itself (key repeat).
    pub(super) handle: LoopHandle<'static, State<D>>,
    pub(super) repeat: KeyRepeat,
}

impl<D: 'static> State<D> {
    pub(super) fn handle_wayland(&mut self) -> Result<(), shellous_wayland::WaylandError> {
        self.shell.wayland.read_and_dispatch()?;
        // Effects triggered by the handlers run once, after all events.
        batch(|| {
            while let Some(event) = self.shell.wayland.next_event() {
                if let Err(e) = self.shell.preprocess(&event) {
                    tracing::error!(error = %e, "handling surface event failed");
                }
                self.handle_keys(&event);
                if let Err(e) = self.handle_per_output(&event) {
                    tracing::error!(error = %e, "managing per-output surfaces failed");
                }
                self.actions.handle_event(&event);
                if let Err(e) = self.handle_toggled_close(&event) {
                    tracing::error!(error = %e, "closing surface failed");
                }
                if let Some(on_event) = &mut self.on_event
                    && let Err(e) = on_event(&mut self.shell, &mut self.data, event)
                {
                    tracing::error!(error = %e, "event callback failed");
                }
            }
        });
        Ok(())
    }
}
