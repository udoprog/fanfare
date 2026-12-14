//! Async: many downloads on one thread, which Ctrl-C stops right away.
//!
//! ```sh
//! cargo run --all-features --example download
//! ```

use std::process::ExitCode;
use std::time::Duration;

use anyhow::bail;
use clap::Parser;
use fanfare::{App, AppBuilder, Flags, Scope};
use tokio::time::sleep;

/// Download the images of every service.
#[derive(Parser)]
pub struct Args {
    #[command(flatten)]
    flags: Flags,
}

struct Image {
    name: &'static str,
    size: u64,
    /// How much of it arrives at a time.
    chunk: usize,
}

const IMAGES: [Image; 6] = [
    image("api", 31_000_000, 260_000),
    image("web", 48_200_000, 310_000),
    image("billing", 22_400_000, 180_000),
    image("search", 64_700_000, 520_000),
    image("mailer", 12_900_000, 150_000),
    image("worker", 18_300_000, 240_000),
];

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse()).await
}

pub async fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags).start().run_async(pull).await
}

async fn pull(scope: Scope) -> Result<(), fanfare::Error> {
    let images = IMAGES.map(|image| (image.name, image));

    scope
        .parallel("pull")
        .at_once(4)
        .run_async(images, async |scope, image| {
            let interrupt = scope.interrupt();

            tokio::select! {
                () = download(scope, image) => Ok(()),
                () = interrupt.wait_async() => bail!("interrupted"),
            }
        })
        .await
        .into_result()?;

    Ok(())
}

/// Nothing here fails, so the steps are ended by hand. If this is interrupted
/// the one which runs is dropped, and so cancelled.
async fn download(scope: Scope, image: Image) {
    let resolving = scope.step("resolving");
    resolving.activity("registry.example.com");
    wait(300).await;
    resolving.ok();

    let downloading = scope.step("downloading");

    for done in (0..image.size).step_by(image.chunk) {
        downloading.progress_bytes(done, image.size);
        wait(25).await;
    }

    downloading.ok();

    let unpacking = scope.step("unpacking");
    wait(700).await;
    unpacking.ok();

    scope.result("6 layers");
}

/// Stands in for the actual work.
async fn wait(millis: u64) {
    sleep(Duration::from_millis(millis)).await;
}

const fn image(name: &'static str, size: u64, chunk: usize) -> Image {
    Image { name, size, chunk }
}
