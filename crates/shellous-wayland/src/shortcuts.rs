//! Global shortcuts: actions the compositor triggers from keys the user
//! binds in the compositor's own config. The shell never sees those keys.
//!
//! Only Hyprland offers this as a Wayland protocol
//! (`hyprland_global_shortcuts_v1`, behind the `hyprland` feature). On
//! other compositors nothing is registered, and shells offer their actions
//! another way (shellous's socket and `shellous msg`).

use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::event::WaylandEvent;
use crate::state::WaylandState;

/// Generated from `protocols/hyprland-global-shortcuts-v1.xml`
/// (hyprwm/hyprland-protocols, BSD-3-Clause).
#[allow(unreachable_pub, unnameable_types, missing_docs, clippy::all)]
pub(crate) mod hyprland {
    use wayland_client;

    pub mod __interfaces {
        wayland_scanner::generate_interfaces!("protocols/hyprland-global-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/hyprland-global-shortcuts-v1.xml");
}

use hyprland::hyprland_global_shortcut_v1::{self, HyprlandGlobalShortcutV1};
use hyprland::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;

/// The compositor's global shortcut manager, if it has one, and the
/// shortcuts registered with it.
#[derive(Default)]
pub(crate) struct GlobalShortcuts {
    manager: Option<HyprlandGlobalShortcutsManagerV1>,
    registered: Vec<(ShortcutName, HyprlandGlobalShortcutV1)>,
}

/// Which shortcut a `hyprland_global_shortcut_v1` object is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShortcutName {
    app_id: String,
    id: String,
}

impl GlobalShortcuts {
    pub(crate) fn new(manager: Option<HyprlandGlobalShortcutsManagerV1>) -> Self {
        Self { manager, registered: Vec::new() }
    }

    pub(crate) fn is_supported(&self) -> bool {
        self.manager.is_some()
    }

    /// Registers `app_id:id`. False if the compositor has no global
    /// shortcuts. Registering the same pair again does nothing: the
    /// compositor would end the connection for it.
    pub(crate) fn register(
        &mut self,
        qh: &QueueHandle<WaylandState>,
        app_id: &str,
        id: &str,
        description: &str,
    ) -> bool {
        let Some(manager) = &self.manager else { return false };
        let name = ShortcutName { app_id: app_id.to_owned(), id: id.to_owned() };
        if self.registered.iter().any(|(n, _)| *n == name) {
            return true;
        }
        // No trigger description: the key is the user's, in their config.
        let shortcut = manager.register_shortcut(
            id.to_owned(),
            app_id.to_owned(),
            description.to_owned(),
            String::new(),
            qh,
            name.clone(),
        );
        tracing::debug!(app_id, id, "global shortcut registered");
        self.registered.push((name, shortcut));
        true
    }
}

impl Drop for GlobalShortcuts {
    fn drop(&mut self) {
        for (_, shortcut) in self.registered.drain(..) {
            shortcut.destroy();
        }
        if let Some(manager) = self.manager.take() {
            manager.destroy();
        }
    }
}

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &HyprlandGlobalShortcutsManagerV1,
        event: <HyprlandGlobalShortcutsManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {} // the manager sends no events
    }
}

impl Dispatch<HyprlandGlobalShortcutV1, ShortcutName> for WaylandState {
    fn event(
        state: &mut Self,
        _: &HyprlandGlobalShortcutV1,
        event: hyprland_global_shortcut_v1::Event,
        name: &ShortcutName,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let pressed = match event {
            hyprland_global_shortcut_v1::Event::Pressed { .. } => true,
            hyprland_global_shortcut_v1::Event::Released { .. } => false,
        };
        state.push_event(WaylandEvent::GlobalShortcut {
            app_id: name.app_id.clone(),
            id: name.id.clone(),
            pressed,
        });
    }
}
