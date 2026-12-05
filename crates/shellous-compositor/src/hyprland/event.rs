//! socket2 event lines (`name>>data`), parsed without allocating.

use crate::WorkspaceId;

/// What one event line means for the state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event<'a> {
    /// The focused output switched to this workspace.
    Workspace(WorkspaceId),
    /// Focus moved to this output, which shows this workspace.
    FocusedMonitor {
        name: &'a str,
        workspace: Option<WorkspaceId>,
    },
    /// The focused window's class and title (both empty: no focus).
    ActiveWindow {
        class: &'a str,
        title: &'a str,
    },
    /// The focused window's address (`None`: no focus).
    ActiveWindowAddress(Option<u64>),
    WindowTitle {
        address: u64,
        title: &'a str,
    },
    /// Workspaces were created, destroyed, renamed, or their window counts
    /// changed: refetch the list.
    Workspaces,
    /// Outputs or workspace placement changed: refetch both lists.
    Monitors,
    Ignored,
}

pub(crate) fn parse(line: &str) -> Event<'_> {
    let Some((name, data)) = line.split_once(">>") else {
        return Event::Ignored;
    };
    match name {
        "workspacev2" => data
            .split_once(',')
            .and_then(|(id, _)| id.parse().ok())
            .map_or(Event::Ignored, Event::Workspace),
        "focusedmonv2" => match data.split_once(',') {
            Some((name, workspace)) => {
                Event::FocusedMonitor { name, workspace: workspace.parse().ok() }
            }
            None => Event::Ignored,
        },
        "activewindow" => {
            // Classes don't contain commas; titles may.
            let (class, title) = data.split_once(',').unwrap_or((data, ""));
            Event::ActiveWindow { class, title }
        }
        "activewindowv2" => Event::ActiveWindowAddress(address(data)),
        "windowtitlev2" => match data.split_once(',') {
            Some((addr, title)) => address(addr)
                .map_or(Event::Ignored, |address| Event::WindowTitle { address, title }),
            None => Event::Ignored,
        },
        "createworkspacev2" | "destroyworkspacev2" | "renameworkspace" | "openwindow"
        | "closewindow" | "movewindowv2" | "fullscreen" => Event::Workspaces,
        "moveworkspacev2" | "monitoraddedv2" | "monitorremovedv2" | "monitorremoved" => {
            Event::Monitors
        }
        _ => Event::Ignored,
    }
}

/// A window address: hex, with or without `0x`.
pub(crate) fn address(s: &str) -> Option<u64> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    if s.is_empty() { None } else { u64::from_str_radix(s, 16).ok() }
}
