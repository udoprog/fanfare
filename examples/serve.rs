//! A command which keeps running, and builds again when something changes. One
//! of the builds fails, and the last good one is still served. It ends by itself
//! after a few changes, or with Ctrl-C.
//!
//! ```sh
//! cargo run --all-features --example serve
//! ```

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Parser;
use fanfare::{App, Flags, Interrupt, Watch};

/// Serve a site of documentation, and build it again when it changes.
#[derive(Parser)]
struct Args {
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
    let args = Args::parse();

    App::new("quill")
        .flags(args.flags)
        .run(|| Watch::start("serve").run(|watch| serve(watch, args.port)))
}

fn serve(watch: &Watch, port: u16) -> Result<()> {
    watch.build("build").run(|| build(48, "plain"))?;
    watch.serving(format_args!("http://127.0.0.1:{port}"));

    for (millis, path, pages, theme) in CHANGES {
        if !wait(millis) {
            break;
        }

        // The build says why it failed, and there is another one to come.
        _ = watch
            .rebuild("build", format_args!("{path} changed"))
            .run(|| build(pages, theme));
    }

    wait(2000);
    Ok(())
}

fn build(pages: usize, theme: &str) -> Result<()> {
    fanfare::step("reading", || {
        wait(200);
        anyhow::Ok(())
    })?;

    fanfare::step("rendering", || {
        for n in 0..pages {
            fanfare::progress(n, pages);
            wait(25);

            if n == 12 {
                find_theme(theme).context("cannot render `docs/tasks.md`")?;
            }
        }

        anyhow::Ok(())
    })?;

    fanfare::result(format_args!(
        "{pages} {}",
        if pages == 1 { "page" } else { "pages" }
    ));

    Ok(())
}

fn find_theme(name: &str) -> Result<()> {
    if name != "plain" {
        fanfare::hint("run `quill themes` to list them");
        bail!("there is no theme named `{name}`");
    }

    Ok(())
}

/// Wait for a change, or for work to be done. Returns `false` after Ctrl-C.
fn wait(millis: u64) -> bool {
    let interrupt = Interrupt::current();

    for _ in 0..millis.div_ceil(25) {
        if interrupt.is_set() {
            return false;
        }

        thread::sleep(Duration::from_millis(25));
    }

    true
}
