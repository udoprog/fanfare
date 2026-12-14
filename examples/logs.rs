//! Logs: what the application and its dependencies say through `tracing` and
//! `log` is shown with the step it happened in.
//!
//! ```sh
//! cargo run --all-features --example logs
//! cargo run --all-features --example logs -- --debug
//! RUST_LOG=registry=trace cargo run --all-features --example logs
//! ```

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use fanfare::{App, AppBuilder, Flags, Scope};

/// Deploy a service, and log what happens.
#[derive(Parser)]
pub struct Args {
    #[command(flatten)]
    flags: Flags,
}

fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    // This crate isn't called `ship`, so it has to be named.
    let app = app.crates([env!("CARGO_CRATE_NAME")]);

    app.flags(args.flags).start().run(|scope| {
        tracing::debug!(path = "/srv/shop/ship.toml", "found settings");
        tracing::info!("using the settings in `ship.toml`");

        scope.step("deploy web").run(|scope| {
            scope.step("pulling").run(pull)?;
            scope.step("checking health").run(check_health)
        })
    })
}

fn pull(scope: &Scope) -> io::Result<()> {
    // What is logged from here on is shown with this step.
    let _logs = scope.span().entered();
    let _span = tracing::info_span!("pull", image = "web").entered();
    tracing::info!(count = 12, "using cached layers");

    for layer in 0..6 {
        scope.progress(layer, 6);
        registry::fetch(layer);
        wait(scope, 500);
    }

    Ok(())
}

fn check_health(scope: &Scope) -> io::Result<()> {
    let _logs = scope.span().entered();

    for attempt in 1..=3 {
        pool::connect(attempt);
        wait(scope, 800);
    }

    tracing::info!(status = 200, "healthy");
    Ok(())
}

/// Stands in for a dependency which uses `tracing`.
mod registry {
    pub(crate) fn fetch(layer: usize) {
        tracing::trace!(target: "registry::client", host = "registry.local", "reusing connection");
        tracing::debug!(target: "registry::client", layer, "fetched");

        if layer == 3 {
            tracing::warn!(target: "registry::client", took = "4.1s", "the registry answered slowly");
        }
    }
}

/// Stands in for a dependency which uses `log`.
mod pool {
    pub(crate) fn connect(attempt: u32) {
        log::debug!(target: "pool", "connecting to 10.0.0.7:443");

        if attempt < 3 {
            log::warn!(target: "pool", "connection refused, trying again");
        }
    }
}

/// Stands in for the actual work.
fn wait(scope: &Scope, millis: u64) {
    let interrupt = scope.interrupt();
    interrupt.wait_timeout(Duration::from_millis(millis));
}
