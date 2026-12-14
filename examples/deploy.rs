//! One task with steps: what each is on, how far it has come, and what came out
//! of it.
//!
//! ```sh
//! cargo run --all-features --example deploy
//! ```

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Parser;
use fanfare::{App, AppBuilder, Flags, Interrupt, Scope, host};

/// Deploy a service.
#[derive(Parser)]
pub struct Args {
    /// The service to deploy.
    #[arg(default_value = "web")]
    service: String,
    #[command(flatten)]
    flags: Flags,
}

const CRATES: [&str; 8] = [
    "libc", "syn", "serde", "bytes", "tokio", "hyper", "rustls", "web",
];

const ASSETS: [&str; 5] = [
    "index.html",
    "css/site.css",
    "fonts/inter.woff2",
    "img/logo.svg",
    "js/app.js",
];

/// The size of the image in bytes.
const IMAGE_SIZE: u64 = 48_200_000;

fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags)
        .start()
        .run(|scope| scope.step(format!("deploy {}", args.service)).run(deploy))
}

fn deploy(scope: &Scope) -> Result<()> {
    fanfare::step("reading manifests", || {
        work(400)?;
        fanfare::result("3 changed");
        anyhow::Ok(())
    })?;

    fanfare::step("building", build)?;
    scope.step("uploading").run(upload)?;
    fanfare::skip("migrating", "the schema is up to date");

    fanfare::step("switching traffic", || {
        fanfare::activity("waiting for 2 of 3 replicas");
        work(1200)?;
        fanfare::warning("one replica was slow to start").hint("run `ship logs web` to see why");
        fanfare::result("revision 42");
        anyhow::Ok(())
    })?;

    fanfare::result("https://web.example.com");
    Ok(())
}

fn build() -> Result<()> {
    fanfare::step("compiling", || {
        for (n, name) in CRATES.iter().enumerate() {
            fanfare::progress(n, CRATES.len());
            fanfare::activity(name);
            work(350)?;
        }

        fanfare::result(format_args!("{} crates", CRATES.len()));
        anyhow::Ok(())
    })?;

    fanfare::step("packing", || {
        work(600)?;
        fanfare::result(fanfare::bytes(IMAGE_SIZE));
        Ok(())
    })
}

/// Both are uploaded at once, so one of them goes on a thread of its own.
fn upload(scope: &Scope) -> Result<()> {
    thread::scope(|threads| {
        let assets = || scope.step("assets").run(|_| upload_assets());

        // `host::thread` is only there for recording this, and not needed otherwise.
        let assets = threads.spawn(host::thread(scope, assets));
        let image = scope.step("image").run(|_| upload_image());

        match assets.join() {
            Ok(assets) => assets.and(image),
            Err(..) => bail!("uploading assets panicked"),
        }
    })
}

fn upload_assets() -> Result<()> {
    for (n, name) in ASSETS.iter().enumerate() {
        fanfare::progress(n, ASSETS.len());
        fanfare::activity(name);
        work(300)?;
    }

    fanfare::result(format_args!("{} files", ASSETS.len()));
    Ok(())
}

fn upload_image() -> Result<()> {
    for done in (0..IMAGE_SIZE).step_by(800_000) {
        fanfare::progress_bytes(done, IMAGE_SIZE);
        work(40)?;
    }

    fanfare::result(fanfare::bytes(IMAGE_SIZE));
    Ok(())
}

/// Stands in for the actual work, which ends early after Ctrl-C.
fn work(millis: u64) -> Result<()> {
    if Interrupt::current().wait_timeout(Duration::from_millis(millis)) {
        bail!("interrupted");
    }

    Ok(())
}
