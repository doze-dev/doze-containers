//! `dzc`: doze-containers' own command. Everything it does is doze's `doze-containers-cli` (the commands, the live view
//! and the real machine they run on); this is the door, named `dzc`, with this release's version.

use std::process::ExitCode;

fn main() -> ExitCode {
    let inv = doze_containers_cli::Invocation::dzc();
    ExitCode::from(doze_containers_cli::process(
        &inv,
        env!("CARGO_PKG_VERSION"),
    ))
}
