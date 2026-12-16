//! A command which keeps running, and builds again when something changes. One
//! of the builds fails, and the last good one is still served. It ends by itself
//! after a few changes, or with Ctrl-C.
//!
//! ```sh
//! cargo run --all-features --example serve
//! ```

use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Parser;
use fanfare::{App, AppBuilder, Flags, Scope, Watch};

/// Serve a site of documentation, and build it again when it changes.
#[derive(Parser)]
pub struct Args {
    /// The port to serve it on.
    #[arg(long, default_value_t = 8080)]
    port: u16,
    #[command(flatten)]
    flags: Flags,
}

/// What somebody changes while this runs: after how long, the file, how many
/// pages that is about, and the theme the site then has.
const CHANGES: [(u64, &str, usize, &str); 4] = [
    (2500, "docs/install.md", 1, "plain"),
    (2000, "quill.toml", 48, "slate"),
    (3000, "quill.toml", 48, "plain"),
    (2000, "docs/tasks.md", 1, "plain"),
];

fn main() -> ExitCode {
    run(App::builder("quill"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags)
        .start()
        .run(|scope| scope.watch("serve").run(|watch| serve(watch, args.port)))
}

fn serve(watch: &Watch, port: u16) -> Result<()> {
    let first = watch.build("build");
    first.run(|scope| build(scope, 48, "plain"))?;
    watch.serving(format_args!("http://127.0.0.1:{port}"));
    watch.forwarding("/search", "http://127.0.0.1:7700");
    watch.watching(["docs", "quill.toml"]);
    watch.waiting();

    for (millis, path, pages, theme) in CHANGES {
        if !wait(watch, millis) {
            break;
        }

        // The build says why it failed, and there is another one to come.
        _ = watch
            .rebuild("build", format_args!("{path} changed"))
            .run(|scope| build(scope, pages, theme));
    }

    wait(watch, 2000);
    Ok(())
}

fn build(scope: &Scope, pages: usize, theme: &str) -> Result<()> {
    let reading = scope.step("reading");
    wait(&reading, 200);
    reading.ok();

    scope.step("rendering").run(|scope| {
        for n in 0..pages {
            scope.progress(n, pages);
            wait(scope, 25);

            if n == 12 {
                find_theme(scope, theme).context("cannot render `docs/tasks.md`")?;
            }
        }

        anyhow::Ok(())
    })?;

    scope.result(format_args!(
        "{pages} {}",
        if pages == 1 { "page" } else { "pages" }
    ));

    Ok(())
}

fn find_theme(scope: &Scope, name: &str) -> Result<()> {
    if name != "plain" {
        scope.hint("run `quill themes` to list them");
        bail!("there is no theme named `{name}`");
    }

    Ok(())
}

/// Wait for a change, or for work to be done. Returns `false` after Ctrl-C.
fn wait(scope: &Scope, millis: u64) -> bool {
    let interrupt = scope.interrupt();
    !interrupt.wait_timeout(Duration::from_millis(millis))
}
