//! Compositor state as signals, shared by every backend.

use std::fmt;
use std::rc::Rc;

use shellous_reactive::{Memo, ReadSignal, Signal, create_root, memo, signal};

use crate::CompositorError;

/// A workspace id as the compositor reports it.
pub type WorkspaceId = i64;

/// A regular (non-special) workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// The output it is on, by name (matches `OutputInfo::name`).
    pub monitor: Option<String>,
    /// Number of windows on it.
    pub windows: u32,
    /// Whether one of its windows is fullscreen.
    pub fullscreen: bool,
}

/// An output as the compositor sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// Output name (matches `OutputInfo::name`).
    pub name: String,
    /// The workspace shown on it.
    pub active_workspace: WorkspaceId,
    /// Whether it has input focus.
    pub focused: bool,
}

/// The focused window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// Compositor-specific window handle.
    pub address: u64,
    /// Application id (Wayland `app_id`, X11 class).
    pub class: String,
    pub title: String,
}

/// What a compositor backend does on request. State flows the other way,
/// through [`Store`].
pub trait Backend {
    /// Short backend name for logs (`"hyprland"`).
    fn name(&self) -> &'static str;

    /// Shows workspace `id` on the focused output, creating it if needed.
    fn focus_workspace(&self, id: WorkspaceId) -> Result<(), CompositorError>;
}

/// Live compositor state: workspaces, outputs and the focused window, as
/// signals. `Copy`, so closures can capture it freely.
///
/// Every signal changes only when its value really changes, so a view
/// bound to it updates only then.
#[derive(Clone, Copy)]
pub struct Compositor {
    workspaces: Signal<Vec<Workspace>>,
    monitors: Signal<Vec<Monitor>>,
    active_window: Signal<Option<Window>>,
    backend: Signal<Rc<dyn Backend>>,
}

impl fmt::Debug for Compositor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compositor").field("backend", &self.backend_name()).finish_non_exhaustive()
    }
}

impl Compositor {
    /// Creates the state for `backend`. The backend keeps the [`Store`] and
    /// writes updates through it. For custom backends; built-in ones come
    /// from [`CompositorService`](crate::CompositorService).
    pub fn new(backend: impl Backend + 'static) -> (Self, Store) {
        let backend: Rc<dyn Backend> = Rc::new(backend);
        // Not owned by whatever scope is current: the state lives as long as
        // the process, whichever view first asked for it.
        let (compositor, _root) = create_root(|| Self {
            workspaces: signal(Vec::new()),
            monitors: signal(Vec::new()),
            active_window: signal(None),
            backend: signal(backend),
        });
        (compositor, Store(compositor))
    }

    /// Regular workspaces, sorted by id. Special (scratchpad) workspaces are
    /// left out.
    pub fn workspaces(&self) -> ReadSignal<Vec<Workspace>> {
        self.workspaces.read_only()
    }

    pub fn monitors(&self) -> ReadSignal<Vec<Monitor>> {
        self.monitors.read_only()
    }

    /// The focused window, if any.
    pub fn active_window(&self) -> ReadSignal<Option<Window>> {
        self.active_window.read_only()
    }

    /// The workspace on the focused output. Creates a memo owned by the
    /// current scope; make one per view, not per item.
    pub fn active_workspace(&self) -> Memo<Option<WorkspaceId>> {
        let monitors = self.monitors;
        memo(move || monitors.with(|m| m.iter().find(|m| m.focused).map(|m| m.active_workspace)))
    }

    /// The workspace shown on `output` (by name), focused or not. For bars
    /// made with `App::per_output`, pass the output's name. Creates a memo
    /// owned by the current scope.
    pub fn active_workspace_on(&self, output: impl Into<String>) -> Memo<Option<WorkspaceId>> {
        let (monitors, output) = (self.monitors, output.into());
        memo(move || {
            monitors.with(|m| m.iter().find(|m| m.name == output).map(|m| m.active_workspace))
        })
    }

    /// Asks the compositor to show workspace `id`. Failures are logged; the
    /// state signals change when the compositor confirms.
    pub fn focus_workspace(&self, id: WorkspaceId) {
        let result = self.backend.with_untracked(|b| b.focus_workspace(id));
        if let Err(error) = result {
            tracing::warn!(%error, id, "focus workspace failed");
        }
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.with_untracked(|b| b.name())
    }
}

/// Write access to a [`Compositor`]'s state, for its backend. Each method
/// notifies only on a real change.
#[derive(Clone, Copy)]
pub struct Store(Compositor);

impl Store {
    /// Replaces the workspace list (special workspaces with negative ids
    /// are dropped, the rest sorted by id).
    pub fn set_workspaces(&self, mut workspaces: Vec<Workspace>) {
        workspaces.retain(|w| w.id >= 0);
        workspaces.sort_unstable_by_key(|w| w.id);
        self.0.workspaces.set_if_changed(workspaces);
    }

    pub fn set_monitors(&self, monitors: Vec<Monitor>) {
        self.0.monitors.set_if_changed(monitors);
    }

    /// The focused output now shows `id`.
    pub fn set_active_workspace(&self, id: WorkspaceId) {
        let changed = self
            .0
            .monitors
            .with_untracked(|m| m.iter().any(|m| m.focused && m.active_workspace != id));
        if changed {
            self.0.monitors.update(|m| {
                for m in m.iter_mut().filter(|m| m.focused) {
                    m.active_workspace = id;
                }
            });
        }
    }

    /// Focus moved to output `name`, which shows `workspace`.
    pub fn set_focused_monitor(&self, name: &str, workspace: Option<WorkspaceId>) {
        let changed = self.0.monitors.with_untracked(|m| {
            m.iter().any(|m| {
                let this = m.name == name;
                m.focused != this || (this && workspace.is_some_and(|w| w != m.active_workspace))
            })
        });
        if changed {
            self.0.monitors.update(|m| {
                for m in m.iter_mut() {
                    m.focused = m.name == name;
                    if let (true, Some(w)) = (m.focused, workspace) {
                        m.active_workspace = w;
                    }
                }
            });
        }
    }

    pub fn set_active_window(&self, window: Option<Window>) {
        self.0.active_window.set_if_changed(window);
    }

    /// The focused window's class and title changed (or focus moved; the
    /// address follows with [`set_active_window_address`](Self::set_active_window_address)).
    /// Reuses the current strings' memory.
    pub fn set_active_window_info(&self, class: &str, title: &str) {
        let same = self.0.active_window.with_untracked(|w| match w {
            Some(w) => w.class == class && w.title == title,
            None => false,
        });
        if same {
            return;
        }
        self.0.active_window.update(|w| {
            let w = w.get_or_insert_with(|| Window {
                address: 0,
                class: String::new(),
                title: String::new(),
            });
            replace(&mut w.class, class);
            replace(&mut w.title, title);
        });
    }

    /// The focused window's address, or `None` when no window has focus.
    pub fn set_active_window_address(&self, address: Option<u64>) {
        let Some(address) = address else {
            self.set_active_window(None);
            return;
        };
        let same = self
            .0
            .active_window
            .with_untracked(|w| w.as_ref().is_some_and(|w| w.address == address));
        if !same {
            self.0.active_window.update(|w| {
                w.get_or_insert_with(|| Window {
                    address,
                    class: String::new(),
                    title: String::new(),
                })
                .address = address;
            });
        }
    }

    /// Window `address` was retitled. Ignored unless it has focus.
    pub fn set_window_title(&self, address: u64, title: &str) {
        let changed = self.0.active_window.with_untracked(|w| {
            w.as_ref().is_some_and(|w| w.address == address && w.title != title)
        });
        if changed {
            self.0.active_window.update(|w| {
                if let Some(w) = w {
                    replace(&mut w.title, title);
                }
            });
        }
    }
}

fn replace(target: &mut String, value: &str) {
    if target != value {
        target.clear();
        target.push_str(value);
    }
}
