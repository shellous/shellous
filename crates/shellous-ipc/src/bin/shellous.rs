//! `shellous msg <action>`: runs an action in the running shells. See
//! [`shellous_ipc::client::cli`].

use std::process::ExitCode;

fn main() -> ExitCode {
    shellous_ipc::client::cli(std::env::args_os().skip(1))
}
