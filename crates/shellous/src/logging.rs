//! Ready-made log output for shells built on shellous.
//!
//! The shellous crates log through [`tracing`]. This module prints those logs
//! to stderr. Pick levels per crate with the `SHELLOUS_LOG` variable:
//!
//! ```text
//! SHELLOUS_LOG=debug                         # everything at debug and above
//! SHELLOUS_LOG=info,shellous_wayland=trace   # trace one crate, info for the rest
//! SHELLOUS_LOG=off                           # silence
//! ```
//!
//! Levels: `error` (broken), `warn` (degraded, e.g. a missing optional
//! protocol), `info` (lifecycle), `debug` (state changes), `trace` (every
//! protocol event, including pointer motion).
//!
//! Disabled levels cost one cached check per call site. To remove them from
//! the binary entirely, enable a `tracing` feature such as
//! `release_max_level_debug` in your shell's `Cargo.toml`.

use std::io::IsTerminal;
use std::str::FromStr;

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt;
use tracing_subscriber::prelude::*;

/// Environment variable read for the log filter.
pub const ENV_VAR: &str = "SHELLOUS_LOG";

/// Logs at `info` and above unless `SHELLOUS_LOG` says otherwise.
pub fn init() {
    init_with_default(LevelFilter::INFO);
}

/// Like [`init`], with a custom level when `SHELLOUS_LOG` is unset or invalid.
///
/// Does nothing if a global subscriber is already installed.
pub fn init_with_default(default: LevelFilter) {
    let fallback = || Targets::new().with_default(default);

    let (filter, invalid) = match std::env::var(ENV_VAR) {
        Ok(spec) => match Targets::from_str(&spec) {
            Ok(targets) => (targets, None),
            Err(e) => (fallback(), Some((spec, e))),
        },
        Err(_) => (fallback(), None),
    };

    let output = fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_timer(fmt::time::uptime())
        .with_target(true)
        .compact();

    if tracing_subscriber::registry().with(output).with(filter).try_init().is_err() {
        return;
    }

    if let Some((spec, error)) = invalid {
        tracing::warn!(%spec, %error, "invalid {ENV_VAR}, using level {default}");
    }
}
