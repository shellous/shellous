//! Key repeat: Wayland leaves repeating held keys to clients.

use std::collections::HashMap;
use std::time::Duration;

use calloop::RegistrationToken;
use calloop::timer::{TimeoutAction, Timer};
use shellous_reactive::batch;
use shellous_wayland::{KeyEvent, KeyState, SeatId, SurfaceId, WaylandEvent};

use super::State;

/// Repeats a held key. Wayland leaves repeating to clients: the compositor
/// only says how fast.
#[derive(Default)]
pub(super) struct KeyRepeat {
    /// Keys per second and delay before the first repeat (ms), per seat.
    /// A rate of 0 turns repeat off.
    pub(super) settings: HashMap<SeatId, (i32, i32)>,
    pub(super) held: Option<HeldKey>,
}

pub(super) struct HeldKey {
    pub(super) seat: SeatId,
    pub(super) surface: SurfaceId,
    pub(super) key: KeyEvent,
    /// Timestamp for the next repeat, on the compositor's clock.
    pub(super) time: u32,
    pub(super) interval_ms: u32,
    pub(super) timer: RegistrationToken,
}

/// Repeat settings until the compositor sends its own (wl_keyboard v4+
/// always does): 25 keys per second after 600 ms.
const DEFAULT_REPEAT: (i32, i32) = (25, 600);

impl<D: 'static> State<D> {
    /// Sends keys to the focused surface's view and repeats held ones.
    pub(super) fn handle_keys(&mut self, event: &WaylandEvent) {
        match event {
            WaylandEvent::KeyboardRepeat { seat, rate, delay } => {
                self.repeat.settings.insert(*seat, (*rate, *delay));
            }
            WaylandEvent::Key { seat, surface, key, time } => {
                if let Some(ui) = self.shell.ui_mut(*surface) {
                    ui.key(key);
                }
                let held = self.repeat.held.as_ref();
                match key.state {
                    KeyState::Pressed if key.repeats => {
                        self.start_repeat(*seat, *surface, key, *time)
                    }
                    KeyState::Released
                        if held.is_some_and(|h| h.seat == *seat && h.key.code == key.code) =>
                    {
                        self.stop_repeat();
                    }
                    _ => {}
                }
            }
            WaylandEvent::KeyboardLeave { seat, .. }
                if self.repeat.held.as_ref().is_some_and(|h| h.seat == *seat) =>
            {
                self.stop_repeat();
            }
            _ => {}
        }
    }

    /// Repeats `key` after the seat's delay, at its rate, until released.
    /// Replaces the key repeating before.
    fn start_repeat(&mut self, seat: SeatId, surface: SurfaceId, key: &KeyEvent, time: u32) {
        self.stop_repeat();
        let (rate, delay) = self.repeat.settings.get(&seat).copied().unwrap_or(DEFAULT_REPEAT);
        let (Ok(rate @ 1..), Ok(delay)) = (u32::try_from(rate), u32::try_from(delay)) else {
            return;
        };
        let interval_ms = (1000 / rate).max(1);
        let timer = Timer::from_duration(Duration::from_millis(delay.into()));
        let interval = Duration::from_millis(interval_ms.into());
        let inserted = self.handle.insert_source(timer, move |_, _, state| {
            if state.repeat_key() {
                TimeoutAction::ToDuration(interval)
            } else {
                TimeoutAction::Drop
            }
        });
        match inserted {
            Ok(timer) => {
                let key = KeyEvent { state: KeyState::Repeated, ..key.clone() };
                let time = time.wrapping_add(delay);
                self.repeat.held = Some(HeldKey { seat, surface, key, time, interval_ms, timer });
            }
            Err(error) => tracing::warn!(%error, "cannot start key repeat"),
        }
    }

    fn stop_repeat(&mut self) {
        if let Some(held) = self.repeat.held.take() {
            self.handle.remove(held.timer);
        }
    }

    /// One repeat of the held key: to the view, then to `on_event`. Returns
    /// false (and forgets the key) if its surface is gone.
    fn repeat_key(&mut self) -> bool {
        let Some(held) = &mut self.repeat.held else { return false };
        if !self.shell.slots.contains_key(held.surface) {
            // The timer drops itself: no `remove` from inside its callback.
            self.repeat.held = None;
            return false;
        }
        let event = WaylandEvent::Key {
            seat: held.seat,
            surface: held.surface,
            key: held.key.clone(),
            time: held.time,
        };
        held.time = held.time.wrapping_add(held.interval_ms);
        batch(|| {
            if let WaylandEvent::Key { surface, key, .. } = &event
                && let Some(ui) = self.shell.ui_mut(*surface)
            {
                ui.key(key);
            }
            if let Some(on_event) = &mut self.on_event
                && let Err(e) = on_event(&mut self.shell, &mut self.data, event)
            {
                tracing::error!(error = %e, "event callback failed");
            }
        });
        true
    }
}
