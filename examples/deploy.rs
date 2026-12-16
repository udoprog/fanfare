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
use fanfare::{App, AppBuilder, Exit, Flags, Scope, host};

/// Deploy a service.
#[derive(Parser)]
pub struct Args {
    /// The service to deploy.
    #[arg(default_value = "web")]
    service: String,
    #[command(flatten)]
    flags: Flags,
}

const CRATES: [(&str, &str); 8] = [
    ("libc", "0.2.180"),
    ("syn", "2.0.111"),
    ("serde", "1.0.228"),
    ("bytes", "1.11.0"),
    ("tokio", "1.48.0"),
    ("hyper", "1.8.1"),
    ("rustls", "0.23.35"),
    ("web", "0.1.0"),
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
    scope.step("reading manifests").run(|scope| {
        work(scope, 400)?;
        scope.result("3 changed");
        anyhow::Ok(())
    })?;

    scope.step("building").run(build)?;
    scope.step("uploading").run(upload)?;
    scope.step("migrating").skip("the schema is up to date");
    scope.step("switching traffic").run(switch_traffic)?;

    scope.result("https://web.example.com");
    Ok(())
}

fn build(scope: &Scope) -> Result<()> {
    scope.step("compiling").run(|scope| {
        let cargo = scope.program("cargo", ["build", "--release"]).start();

        for (n, (name, version)) in CRATES.iter().enumerate() {
            scope.progress(n, CRATES.len());
            scope.activity(name);
            cargo.output(format!("   Compiling {name} v{version}\n"));
            work(scope, 350)?;
        }

        cargo.end(Exit::Code(0));
        scope.result(format_args!("{} crates", CRATES.len()));
        anyhow::Ok(())
    })?;

    scope.step("packing").run(|scope| {
        work(scope, 600)?;
        scope.result(fanfare::bytes(IMAGE_SIZE));
        Ok(())
    })
}

/// Both are uploaded at once, so one of them goes on a thread of its own.
fn upload(scope: &Scope) -> Result<()> {
    thread::scope(|threads| {
        let assets = || scope.step("assets").run(upload_assets);

        // `host::thread` is only there for recording this, and not needed otherwise.
        let assets = threads.spawn(host::thread(scope, assets));
        let image = scope.step("image").run(upload_image);

        match assets.join() {
            Ok(assets) => assets.and(image),
            Err(..) => bail!("uploading assets panicked"),
        }
    })
}

fn upload_assets(scope: &Scope) -> Result<()> {
    for (n, name) in ASSETS.iter().enumerate() {
        scope.progress(n, ASSETS.len());
        scope.activity(name);
        work(scope, 300)?;
    }

    scope.result(format_args!("{} files", ASSETS.len()));
    Ok(())
}

fn upload_image(scope: &Scope) -> Result<()> {
    for done in (0..IMAGE_SIZE).step_by(800_000) {
        scope.progress_bytes(done, IMAGE_SIZE);
        work(scope, 40)?;
    }

    scope.result(fanfare::bytes(IMAGE_SIZE));
    Ok(())
}

fn switch_traffic(scope: &Scope) -> Result<()> {
    scope.activity("waiting for 2 of 3 replicas");
    work(scope, 1200)?;

    scope
        .warning("one replica was slow to start")
        .hint("run `ship logs web` to see why");

    scope.result("revision 42");
    Ok(())
}

/// Stands in for the actual work, which ends early after Ctrl-C.
fn work(scope: &Scope, millis: u64) -> Result<()> {
    let interrupt = scope.interrupt();

    if interrupt.wait_timeout(Duration::from_millis(millis)) {
        bail!("interrupted");
    }

    Ok(())
}
