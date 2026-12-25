//! Command-line interface.
//!
//! [`run`] parses arguments, installs logging and signal handling, executes
//! the selected command, and maps the outcome to a process exit code:
//!
//! | Code | Meaning                        |
//! |------|--------------------------------|
//! | 0    | success                        |
//! | 1    | runtime error                  |
//! | 2    | usage error                    |
//! | 130  | interrupted (128 + `SIGINT`)   |

mod duration;
mod peer;
mod scan;

use std::error::Error as StdError;
use std::io::{self, IsTerminal as _};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tokio_util::sync::CancellationToken;
use tracing::debug;
use tracing_subscriber::EnvFilter;

use crate::ble::{self, AttError, DeviceAddress, Peer, Session};
use crate::output::{Format, Writer};

use self::duration::parse_duration;

/// The program version: the value of `BLUE_CRAB_VERSION` at build time when
/// set (the Makefile supplies `git describe` output), otherwise the crate
/// version.
pub const VERSION: &str = match option_env!("BLUE_CRAB_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_INTERRUPTED: u8 = 130;

/// Bluetooth Low Energy diagnostics toolkit.
#[derive(Debug, Parser)]
#[command(
    name = "blue-crab",
    version = VERSION,
    about = "BLE diagnostics toolkit",
    long_about = "blue-crab is a Bluetooth Low Energy diagnostics toolkit: scan for \
                  advertisers, enumerate GATT services, and read, write, or watch \
                  characteristics.\n\n\
                  Diagnostic data goes to stdout; logs go to stderr."
)]
struct Cli {
    /// Adapter id, e.g. hci1 (linux only; default adapter if omitted)
    #[arg(long, global = true, value_name = "ID")]
    adapter: Option<String>,

    /// Output format (json is newline-delimited when streaming)
    #[arg(short, long, global = true, value_enum, default_value_t = Format::Table)]
    output: Format,

    /// Connect timeout, including the time needed to locate the device
    #[arg(long, global = true, value_parser = parse_duration, default_value = "10s")]
    timeout: Duration,

    /// Enable debug logging
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Scan(scan::ScanArgs),
    Info(peer::InfoArgs),
    Read(peer::ReadArgs),
    Write(peer::WriteArgs),
    Watch(peer::WatchArgs),
    /// Print the version
    Version,
}

/// Errors that end a command.
#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error(transparent)]
    Ble(#[from] ble::Error),

    #[error("writing output")]
    Output(#[source] io::Error),
}

impl CliError {
    fn exit_code(&self) -> u8 {
        match self {
            Self::Ble(ble::Error::Cancelled) => EXIT_INTERRUPTED,
            _ => EXIT_FAILURE,
        }
    }

    /// Reports whether the error is the downstream reader closing the pipe,
    /// which ends output normally (e.g. `blue-crab scan | head`).
    fn is_broken_pipe(&self) -> bool {
        matches!(self, Self::Output(e) if e.kind() == io::ErrorKind::BrokenPipe)
    }
}

/// Settings and resources shared by all commands.
struct Context {
    adapter: Option<String>,
    format: Format,
    timeout: Duration,
    cancel: CancellationToken,
}

impl Context {
    async fn session(&self) -> Result<Session, CliError> {
        Ok(Session::open(self.adapter.as_deref()).await?)
    }

    fn writer(&self) -> Writer<io::Stdout> {
        Writer::new(io::stdout(), self.format)
    }

    /// Opens a session, connects to `address`, runs `body`, and always
    /// disconnects afterwards. A failure to disconnect is logged rather than
    /// returned, so it never masks the outcome of `body`.
    async fn with_peer<T>(
        &self,
        address: &DeviceAddress,
        body: impl AsyncFnOnce(&Peer) -> Result<T, CliError>,
    ) -> Result<T, CliError> {
        let session = self.session().await?;
        let peer = session.connect(address, self.timeout, &self.cancel).await?;
        let result = body(&peer).await;
        if let Err(err) = peer.disconnect().await {
            debug!(%address, error = %Report(&err), "disconnecting");
        }
        result
    }

    /// Runs `fut` to completion unless cancellation is requested first.
    async fn until_cancelled<T>(
        &self,
        fut: impl Future<Output = Result<T, ble::Error>>,
    ) -> Result<T, CliError> {
        match self.cancel.run_until_cancelled(fut).await {
            Some(result) => Ok(result?),
            None => Err(ble::Error::Cancelled.into()),
        }
    }
}

/// Runs the command line and returns the process exit code.
pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(EXIT_USAGE));
        }
    };
    init_logging(cli.verbose);

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("blue-crab: starting async runtime: {err}");
            return ExitCode::from(EXIT_FAILURE);
        }
    };

    let ctx = Context {
        adapter: cli.adapter,
        format: cli.output,
        timeout: cli.timeout,
        cancel: CancellationToken::new(),
    };
    let result = runtime.block_on(async {
        watch_signals(ctx.cancel.clone());
        execute(&ctx, cli.command).await
    });
    // Background cleanup (e.g. closing an abandoned connection) gets a brief
    // window to finish; anything still pending is dropped.
    runtime.shutdown_timeout(Duration::from_millis(500));

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.is_broken_pipe() => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("blue-crab: {}", Report(&err));
            ExitCode::from(err.exit_code())
        }
    }
}

async fn execute(ctx: &Context, command: Command) -> Result<(), CliError> {
    match command {
        Command::Scan(args) => scan::run(ctx, args).await,
        Command::Info(args) => peer::info(ctx, args).await,
        Command::Read(args) => peer::read(ctx, args).await,
        Command::Write(args) => peer::write(ctx, args).await,
        Command::Watch(args) => peer::watch(ctx, args).await,
        Command::Version => {
            use std::io::Write as _;
            writeln!(io::stdout(), "blue-crab {VERSION}").map_err(CliError::Output)
        }
    }
}

/// Installs a stderr logger. `-v` raises this crate's level to debug;
/// `RUST_LOG`, when set, takes precedence.
fn init_logging(verbose: bool) {
    let default = if verbose {
        "warn,blue_crab=debug"
    } else {
        "warn,blue_crab=info"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .with_target(false)
        .init();
}

/// Cancels `cancel` on the first interrupt or termination signal. A second
/// signal exits immediately, in case cleanup is stuck in the platform stack.
fn watch_signals(cancel: CancellationToken) {
    tokio::spawn(async move {
        if let Err(err) = shutdown_signal().await {
            debug!(error = %err, "installing signal handler");
            return;
        }
        cancel.cancel();
        if shutdown_signal().await.is_ok() {
            std::process::exit(i32::from(EXIT_INTERRUPTED));
        }
    });
}

#[cfg(unix)]
async fn shutdown_signal() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

/// Formats an error with its full chain of sources, separated by `": "`,
/// and appends the decoded ATT error when the chain carries one.
struct Report<'a>(&'a (dyn StdError + 'static));

impl std::fmt::Display for Report<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(err) = source {
            write!(f, ": {err}")?;
            source = err.source();
        }
        if let Some(att) = AttError::find(self.0) {
            write!(f, " ({att})")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("Operation failed with ATT error: 0x0e")]
    struct PlatformError;

    #[test]
    fn report_joins_source_chain() {
        let err = CliError::Output(io::Error::other("disk full"));
        assert_eq!(Report(&err).to_string(), "writing output: disk full");
    }

    #[test]
    fn report_decodes_att_errors() {
        let err = ble::Error::Bluetooth {
            operation: "reading 00002a37-0000-1000-8000-00805f9b34fb".to_owned(),
            source: btleplug::Error::Other(Box::new(PlatformError)),
        };
        assert_eq!(
            Report(&err).to_string(),
            "reading 00002a37-0000-1000-8000-00805f9b34fb: \
             Operation failed with ATT error: 0x0e \
             (ATT 0x0e Unlikely Error: the request encountered an unlikely error and could not be completed)"
        );
    }

    #[test]
    fn exit_codes_follow_convention() {
        assert_eq!(
            CliError::from(ble::Error::Cancelled).exit_code(),
            EXIT_INTERRUPTED
        );
        assert_eq!(
            CliError::from(ble::Error::NoAdapter).exit_code(),
            EXIT_FAILURE
        );
        let pipe = CliError::Output(io::ErrorKind::BrokenPipe.into());
        assert!(pipe.is_broken_pipe());
    }

    #[test]
    fn cli_definition_is_consistent() {
        use clap::CommandFactory as _;
        Cli::command().debug_assert();
    }
}
