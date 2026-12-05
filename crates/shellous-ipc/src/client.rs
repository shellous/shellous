//! The asking side: find running shells, send them requests. Blocking,
//! std only. Also the `shellous` command line ([`cli`]), so a shell's own
//! binary can offer the same commands.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::{IpcError, MAX_REPLY, Reply, Request, socket_dir, validate_name};

/// How long a shell may take to answer.
const TIMEOUT: Duration = Duration::from_secs(2);

/// A shell that has a socket in the session's socket directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningShell {
    pub app_id: String,
    pub path: PathBuf,
}

/// Shells of this compositor session, by app id. May include sockets of
/// shells that died; asking those fails with `ConnectionRefused`.
pub fn running() -> Result<Vec<RunningShell>, IpcError> {
    Ok(running_in(&socket_dir()?))
}

/// Shells with a socket in `dir`, by app id.
pub fn running_in(dir: &Path) -> Vec<RunningShell> {
    let mut shells: Vec<RunningShell> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let app_id = path.file_name()?.to_str()?.strip_suffix(".sock")?.to_owned();
            Some(RunningShell { app_id, path })
        })
        .collect();
    shells.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    shells
}

/// Sends `request` to the shell listening at `path` and waits for its reply.
pub fn request(path: &Path, request: &Request) -> Result<Reply, IpcError> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(&request.encode())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = Vec::new();
    (&mut stream).take(MAX_REPLY as u64).read_to_end(&mut reply)?;
    Reply::decode(&reply)
}

/// True for a socket nobody listens on any more.
fn is_gone(error: &IpcError) -> bool {
    matches!(error, IpcError::Io(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound))
}

const USAGE: &str = "\
usage: shellous msg [-i <app-id>] <action> [<arg>...]
           Runs an action in the running shells that offer it.
       shellous list [-i <app-id>]
           Lists the running shells and their actions.

Bind a key to an action in your compositor's config, e.g.
  Hyprland:   hl.bind(\"SUPER + W\", hl.dsp.exec_cmd(\"shellous msg wallpapers\"))
  Sway:       bindsym $mod+w exec shellous msg wallpapers
  niri:       Mod+W { spawn \"shellous\" \"msg\" \"wallpapers\"; }";

/// Runs the `shellous` command line on `args` (without the program name),
/// printing to stdout and stderr.
///
/// A shell's own binary can hand its arguments here to offer the same
/// commands (`myshell msg wallpapers`).
pub fn cli(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args = args.into_iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let code =
        run_cli(socket_dir(), args, &mut std::io::stdout().lock(), &mut std::io::stderr().lock());
    ExitCode::from(code)
}

/// [`cli`] against the sockets in `dir`. Returns the exit code: 0 done,
/// 1 nothing ran or a shell failed, 2 bad usage.
pub(crate) fn run_cli(
    dir: Result<PathBuf, IpcError>,
    args: Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let mut args = args.into_iter().peekable();
    let command = args.next().unwrap_or_default();
    if matches!(command.as_str(), "" | "help" | "-h" | "--help") {
        // Asked for: stdout, success. Missing: stderr, usage error.
        if command.is_empty() {
            let _ = writeln!(err, "{USAGE}");
            return 2;
        }
        let _ = writeln!(out, "{USAGE}");
        return 0;
    }
    let instance = if args.peek().is_some_and(|a| a == "-i" || a == "--instance") {
        args.next();
        match args.next() {
            Some(id) => Some(id),
            None => {
                let _ = writeln!(err, "shellous: -i needs an app id\n\n{USAGE}");
                return 2;
            }
        }
    } else {
        None
    };
    if let Some(id) = &instance
        && let Err(error) = validate_name(id)
    {
        let _ = writeln!(err, "shellous: {error}");
        return 2;
    }
    let request = match command.as_str() {
        "msg" => match args.next() {
            Some(action) => Request::Run { action, args: args.collect() },
            None => {
                let _ = writeln!(err, "shellous: msg needs an action\n\n{USAGE}");
                return 2;
            }
        },
        "list" if args.peek().is_none() => Request::List,
        "list" => {
            let _ = writeln!(err, "shellous: list takes no arguments besides -i\n\n{USAGE}");
            return 2;
        }
        _ => {
            let _ = writeln!(err, "shellous: unknown command '{command}'\n\n{USAGE}");
            return 2;
        }
    };

    let dir = match dir {
        Ok(dir) => dir,
        Err(error) => {
            let _ = writeln!(err, "shellous: {error}");
            return 1;
        }
    };
    let shells: Vec<RunningShell> = running_in(&dir)
        .into_iter()
        .filter(|s| instance.as_ref().is_none_or(|id| *id == s.app_id))
        .collect();

    let mut done = 0;
    let mut failed = false;
    for shell in &shells {
        match self::request(&shell.path, &request) {
            Ok(Reply::Ok(body)) => {
                done += 1;
                match &request {
                    Request::List => {
                        let _ = writeln!(out, "{}", shell.app_id);
                        for line in body.lines() {
                            let (action, description) = line.split_once('\t').unwrap_or((line, ""));
                            let _ = writeln!(out, "  {action:<20} {description}");
                        }
                    }
                    Request::Run { .. } => {
                        let _ = write!(out, "{body}");
                    }
                }
            }
            Ok(Reply::Unknown) => {}
            Ok(Reply::Error(message)) => {
                failed = true;
                let _ = writeln!(err, "shellous: {}: {message}", shell.app_id);
            }
            Err(error) if is_gone(&error) => {}
            Err(error) => {
                failed = true;
                let _ = writeln!(err, "shellous: {}: {error}", shell.app_id);
            }
        }
    }

    if done == 0 && !failed {
        let message = match (&request, &instance) {
            (_, Some(id)) if shells.is_empty() => format!("no running shell with app id '{id}'"),
            (Request::Run { action, .. }, Some(id)) => {
                format!("'{id}' has no action '{action}' (see `shellous list`)")
            }
            (Request::Run { action, .. }, None) => {
                format!("no running shell offers action '{action}' (see `shellous list`)")
            }
            (Request::List, _) => "no running shells".to_owned(),
        };
        let _ = writeln!(err, "shellous: {message}");
        return 1;
    }
    u8::from(failed)
}
