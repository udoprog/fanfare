//! Async: many downloads on one thread, which Ctrl-C stops right away.
//!
//! ```sh
//! cargo run --all-features --example download
//! ```

use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Parser;
use fanfare::{App, Flags, Interrupt, Parallel};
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
    run(Args::parse()).await
}

pub async fn run(args: Args) -> ExitCode {
    App::builder("ship")
        .flags(args.flags)
        .start()
        .run_async(|_| pull())
        .await
}

async fn pull() -> Result<(), fanfare::Error> {
    let images = IMAGES.map(|image| (image.name, image));

    Parallel::new("pull")
        .at_once(4)
        .run_async(images, async |_, image| {
            let interrupt = Interrupt::current();

            tokio::select! {
                result = download(image) => result,
                () = interrupt.wait_async() => bail!("interrupted"),
            }
        })
        .await
        .into_result()?;

    Ok(())
}

async fn download(image: Image) -> Result<()> {
    fanfare::step_async("resolving", async {
        fanfare::activity("registry.example.com");
        wait(300).await;
        anyhow::Ok(())
    })
    .await?;

    fanfare::step_async("downloading", async {
        for done in (0..image.size).step_by(image.chunk) {
            fanfare::progress_bytes(done, image.size);
            wait(25).await;
        }

        anyhow::Ok(())
    })
    .await?;

    fanfare::step_async("unpacking", async {
        wait(700).await;
        anyhow::Ok(())
    })
    .await?;

    fanfare::result("6 layers");
    Ok(())
}

/// Stands in for the actual work.
async fn wait(millis: u64) {
    sleep(Duration::from_millis(millis)).await;
}

const fn image(name: &'static str, size: u64, chunk: usize) -> Image {
    Image { name, size, chunk }
}
