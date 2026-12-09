//! Named actions a running shell offers to the outside world, over a Unix
//! socket, and the `shellous` command that runs them.
//!
//! A shell never watches global input and never picks a key. It offers
//! actions by name (`wallpapers`, `launcher`), and the user binds keys to
//! them in their compositor's own config, which works on every compositor:
//!
//! ```text
//! # Hyprland                       hl.bind("SUPER + W", hl.dsp.exec_cmd("shellous msg wallpapers"))
//! # Sway, river                    bindsym $mod+w exec shellous msg wallpapers
//! # niri                           Mod+W { spawn "shellous" "msg" "wallpapers"; }
//! ```
//!
//! # Sockets
//!
//! Each shell listens on `$XDG_RUNTIME_DIR/shellous/<display>/<app-id>.sock`,
//! where `<display>` is its `WAYLAND_DISPLAY`: a key bound in a compositor
//! reaches the shells of that compositor session only. The app id names the
//! shell (by default its executable's name); two running shells cannot share
//! one, so the socket also tells whether a shell of that name already runs.
//!
//! # Protocol
//!
//! One request per connection. The client writes NUL-separated fields and
//! shuts down its writing side; the server answers and closes.
//!
//! - `run␀<action>[␀<arg>…]`: runs an action. Reply `ok`, then the action's
//!   output (empty for now), or `unknown`.
//! - `list`: reply `ok`, then one `<action>\t<description>` line per action.
//!
//! Any other failure replies `error: <message>`.

pub mod client;
#[cfg(feature = "server")]
mod server;

#[cfg(test)]
mod tests;

use std::env;
use std::path::PathBuf;

use thiserror::Error;

#[cfg(feature = "server")]
pub use server::Server;

/// Longest request a server reads. Generous: requests are a name and a
/// few arguments.
pub const MAX_REQUEST: usize = 64 * 1024;

/// Longest reply a client reads.
pub const MAX_REPLY: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("XDG_RUNTIME_DIR is not set: no place for the shell's socket")]
    NoRuntimeDir,

    #[error(
        "'{0}' is not a valid name: use 1-64 of A-Z a-z 0-9 . _ -, starting with a letter or digit"
    )]
    InvalidName(String),

    #[error("another shell with app id '{0}' is running")]
    Taken(String),

    #[error("socket: {0}")]
    Io(#[from] std::io::Error),

    #[error("bad message: {0}")]
    Protocol(String),
}

/// What a client asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Run `action` with `args`.
    Run { action: String, args: Vec<String> },
    /// The shell's actions and their descriptions.
    List,
}

/// What a server answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Done; the body is the request's output (may be empty).
    Ok(String),
    /// The shell has no action of that name.
    Unknown,
    /// Something went wrong.
    Error(String),
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let fields: Vec<&str> = match self {
            Self::Run { action, args } => ["run", action.as_str()]
                .into_iter()
                .chain(args.iter().map(String::as_str))
                .collect(),
            Self::List => vec!["list"],
        };
        fields.join("\0").into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| IpcError::Protocol("not UTF-8".into()))?;
        let mut fields = text.split('\0');
        match fields.next() {
            Some("run") => {
                let action = fields.next().filter(|a| !a.is_empty());
                let action = action.ok_or_else(|| IpcError::Protocol("run: no action".into()))?;
                Ok(Self::Run {
                    action: action.to_owned(),
                    args: fields.map(str::to_owned).collect(),
                })
            }
            Some("list") => Ok(Self::List),
            Some("") | None => Err(IpcError::Protocol("empty request".into())),
            Some(other) => Err(IpcError::Protocol(format!("unknown request '{other}'"))),
        }
    }
}

impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Ok(body) => format!("ok\n{body}"),
            Self::Unknown => "unknown\n".to_owned(),
            Self::Error(message) => format!("error: {message}\n"),
        }
        .into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, IpcError> {
        let text = String::from_utf8_lossy(bytes);
        let (status, body) = text.split_once('\n').unwrap_or((&text, ""));
        match status {
            "ok" => Ok(Self::Ok(body.to_owned())),
            "unknown" => Ok(Self::Unknown),
            _ => match status.strip_prefix("error: ") {
                Some(message) => Ok(Self::Error(message.to_owned())),
                None => Err(IpcError::Protocol(format!("unexpected reply '{status}'"))),
            },
        }
    }
}

/// Whether `name` works as an action name or app id; see [`validate_name`].
pub(crate) fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Checks that `name` works as an action name or app id: 1-64 ASCII
/// letters, digits, `.`, `_` or `-`, starting with a letter or digit. Safe in
/// file names, shell commands and compositor configs (no `:` or spaces).
///
/// Errors with [`IpcError::InvalidName`] otherwise.
pub fn validate_name(name: &str) -> Result<(), IpcError> {
    if is_valid_name(name) { Ok(()) } else { Err(IpcError::InvalidName(name.to_owned())) }
}

/// Where the shells of this compositor session put their sockets.
pub fn socket_dir() -> Result<PathBuf, IpcError> {
    let runtime =
        env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).ok_or(IpcError::NoRuntimeDir)?;
    // WAYLAND_DISPLAY may be an absolute path: flatten it to one component.
    let display =
        env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".to_owned()).replace('/', "_");
    Ok(PathBuf::from(runtime).join("shellous").join(display))
}

/// The socket of the shell named `app_id` in this compositor session.
pub fn socket_path(app_id: &str) -> Result<PathBuf, IpcError> {
    validate_name(app_id)?;
    Ok(socket_dir()?.join(format!("{app_id}.sock")))
}

/// The app id a shell gets when it sets none: its executable's name if
/// that is a valid name, else `shellous`.
pub fn default_app_id() -> String {
    env::current_exe()
        .ok()
        .and_then(|exe| exe.file_stem()?.to_str().map(str::to_owned))
        .filter(|name| is_valid_name(name))
        .unwrap_or_else(|| "shellous".to_owned())
}
