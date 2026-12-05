//! Request socket (`.socket.sock`): one command per connection, reply until
//! EOF. Used for snapshots and dispatches, never per frame.

use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::{CompositorError, Monitor, Window, Workspace, WorkspaceId};

/// A stuck compositor must not freeze the shell's event loop for long.
const TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) struct Ipc {
    pub(crate) dir: PathBuf,
    /// Whether `dispatch` takes Lua (0.57+) or the old `name args` form.
    /// Learned on the first dispatch.
    lua: Cell<Option<bool>>,
}

impl Ipc {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir, lua: Cell::new(None) }
    }

    pub(crate) fn request(&self, command: &str) -> Result<Vec<u8>, CompositorError> {
        let mut stream = UnixStream::connect(self.dir.join(".socket.sock"))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.write_all(command.as_bytes())?;
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply)?;
        Ok(reply)
    }

    fn json<T: for<'de> Deserialize<'de>>(&self, what: &str) -> Result<T, CompositorError> {
        let reply = self.request(&format!("j/{what}"))?;
        serde_json::from_slice(&reply)
            .map_err(|e| CompositorError::Protocol(format!("{what}: {e}")))
    }

    pub(crate) fn workspaces(&self) -> Result<Vec<Workspace>, CompositorError> {
        let raw: Vec<RawWorkspace> = self.json("workspaces")?;
        Ok(raw
            .into_iter()
            .map(|w| Workspace {
                id: w.id,
                name: w.name,
                monitor: w.monitor.filter(|m| !m.is_empty() && m != "?"),
                windows: w.windows,
                fullscreen: w.hasfullscreen,
            })
            .collect())
    }

    pub(crate) fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
        let raw: Vec<RawMonitor> = self.json("monitors")?;
        Ok(raw
            .into_iter()
            .map(|m| Monitor {
                name: m.name,
                active_workspace: m.active_workspace.id,
                focused: m.focused,
            })
            .collect())
    }

    pub(crate) fn active_window(&self) -> Result<Option<Window>, CompositorError> {
        let raw: RawWindow = self.json("activewindow")?;
        Ok(raw.address.as_deref().and_then(super::event::address).map(|address| Window {
            address,
            class: raw.class.unwrap_or_default(),
            title: raw.title.unwrap_or_default(),
        }))
    }

    pub(crate) fn focus_workspace(&self, id: WorkspaceId) -> Result<(), CompositorError> {
        let lua = format!("dispatch hl.dsp.focus({{workspace = {id}}})");
        let legacy = format!("dispatch workspace {id}");
        self.dispatch(&lua, &legacy)
    }

    /// Sends the dispatch in the syntax this Hyprland understands, trying
    /// Lua first until one works.
    fn dispatch(&self, lua: &str, legacy: &str) -> Result<(), CompositorError> {
        let order = match self.lua.get() {
            Some(true) => [Some(lua), None],
            Some(false) => [Some(legacy), None],
            None => [Some(lua), Some(legacy)],
        };
        let mut last = String::new();
        for command in order.into_iter().flatten() {
            let reply = self.request(command)?;
            let reply = String::from_utf8_lossy(&reply);
            if reply.trim() == "ok" {
                self.lua.set(Some(command == lua));
                return Ok(());
            }
            last = reply.trim().to_owned();
        }
        Err(CompositorError::Dispatch(last))
    }
}

#[derive(Deserialize)]
struct RawWorkspace {
    id: WorkspaceId,
    name: String,
    monitor: Option<String>,
    #[serde(default)]
    windows: u32,
    #[serde(default)]
    hasfullscreen: bool,
}

#[derive(Deserialize)]
struct RawMonitor {
    name: String,
    #[serde(default)]
    focused: bool,
    #[serde(rename = "activeWorkspace")]
    active_workspace: RawRef,
}

#[derive(Deserialize)]
struct RawRef {
    id: WorkspaceId,
}

/// `{}` when no window has focus.
#[derive(Deserialize)]
struct RawWindow {
    address: Option<String>,
    class: Option<String>,
    title: Option<String>,
}
