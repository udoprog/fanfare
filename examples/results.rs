//! Results: a list, a table and a diff, which go to stdout. A diff is a patch
//! when it is written to a file.
//!
//! ```sh
//! cargo run --all-features --example results -- list
//! cargo run --all-features --example results -- table
//! cargo run --all-features --example results -- diff
//! ```

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use fanfare::{App, AppBuilder, Cell, Diff, Flags, Interrupt, List, Table};

/// Look at what is deployed.
#[derive(Parser)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    flags: Flags,
}

#[derive(Subcommand)]
enum Command {
    /// List the manifests.
    List,
    /// Show a table of what is deployed.
    Table,
    /// Show how the manifests differ from what is deployed.
    Diff,
}

/// The services: their revision, how large the image is, when they were
/// deployed, and a note.
const SERVICES: [(&str, u32, u64, &str, &str); 5] = [
    ("api", 118, 31_000_000, "2026-12-09", ""),
    (
        "billing",
        7,
        22_400_000,
        "2026-11-30",
        "frozen until the audit is done",
    ),
    ("search", 64, 64_700_000, "2026-12-02", ""),
    ("web", 42, 48_200_000, "2026-12-11", "new landing page"),
    ("worker", 23, 18_300_000, "2026-12-11", ""),
];

const WEB: &str = "image = \"web\"\nport = 8080\nreplicas = 2\ntimeout = \"30s\"\n";
const CACHE: &str = "image = \"cache\"\nreplicas = 1\n";

fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags).start().run(|_| show(args.command))
}

fn show(command: Command) -> io::Result<()> {
    fanfare::step("asking the cluster", ask)?;

    match command {
        Command::List => list(),
        Command::Table => table(),
        Command::Diff => diff(),
    }

    Ok(())
}

fn ask() -> io::Result<()> {
    for (n, (name, ..)) in SERVICES.iter().enumerate() {
        fanfare::progress(n, SERVICES.len());
        fanfare::activity(name);
        wait(1000);
    }

    Ok(())
}

fn list() {
    List::new(SERVICES.map(|(name, ..)| format!("services/{name}.toml"))).print();
}

fn table() {
    let mut table = Table::new()
        .column("service")
        .number("revision")
        .number("image")
        .column("deployed")
        .column("note");

    for (name, revision, size, deployed, note) in SERVICES {
        table.row([
            Cell::from(name),
            Cell::from(revision),
            Cell::bytes(size),
            Cell::from(deployed),
            Cell::from(note),
        ]);
    }

    table.print();
}

fn diff() {
    let new = WEB.replace("replicas = 2", "replicas = 3");
    Diff::changed("services/web.toml", WEB, new).print();
    Diff::created("services/cache.toml", CACHE).print();
}

/// Stands in for the actual work.
fn wait(millis: u64) {
    Interrupt::current().wait_timeout(Duration::from_millis(millis));
}
