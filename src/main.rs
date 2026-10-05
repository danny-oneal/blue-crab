//! Entry point for the `blue-crab` command.

use std::process::ExitCode;

fn main() -> ExitCode {
    blue_crab::cli::run()
}
