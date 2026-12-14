//! Questions: one of many tasks asks for a confirmation, a version and a secret,
//! and the others go on in the meantime.
//!
//! ```sh
//! cargo run --all-features --example ask
//! ```
//!
//! Where nobody can answer, such as in CI, the error says what to do instead:
//!
//! ```sh
//! cargo run --all-features --example ask < /dev/null
//! SHIP_TOKEN=secret cargo run --all-features --example ask -- --yes < /dev/null
//! ```

use std::env;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Parser;
use fanfare::{App, AppBuilder, Flags, Scope};
use tokio::time::sleep;

/// Publish the image of every service.
#[derive(Parser)]
pub struct Args {
    /// Publish what is public without asking, as its next version.
    #[arg(long)]
    yes: bool,
    /// What `SHIP_TOKEN` is set to.
    #[arg(skip)]
    token: Option<String>,
    #[command(flatten)]
    flags: Flags,
}

struct Service {
    name: &'static str,
    /// The next version.
    version: &'static str,
    layers: usize,
    /// Whether anyone can see it, so that there is no way back.
    is_public: bool,
}

const SERVICES: [Service; 4] = [
    service("web", "1.8.3", 12, true),
    service("api", "118.0.0", 45, false),
    service("search", "64.0.0", 80, false),
    service("mailer", "15.0.0", 30, false),
];

const REGISTRY: &str = "registry.example.com";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let token = env::var("SHIP_TOKEN").ok();

    let args = Args {
        token,
        ..Args::parse()
    };

    run(App::builder("ship"), args).await
}

pub async fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags)
        .start()
        .run_async(|scope| publish_all(scope, args.yes, args.token.as_deref()))
        .await
}

async fn publish_all(scope: Scope, yes: bool, token: Option<&str>) -> Result<(), fanfare::Error> {
    scope
        .parallel("publish")
        .at_once(SERVICES.len())
        .run_async(SERVICES.map(|s| (s.name, s)), |scope, service| {
            publish(scope, service, yes, token)
        })
        .await
        .into_result()?;

    Ok(())
}

async fn publish(scope: Scope, service: Service, yes: bool, token: Option<&str>) -> Result<()> {
    let mut version = service.version.to_owned();

    if service.is_public {
        // All tasks share a thread, so `ask` would keep the others from going on.
        if !yes {
            let question = format!("publish {} for everyone to see?", service.name);
            let confirm = scope.confirm(question, "pass `--yes` to publish it without asking");

            if !confirm.ask_async().await? {
                scope.skip_task("not to be published");
                return Ok(());
            }

            version = scope
                .input("which version?", "pass `--yes` for the next one")
                .default(version)
                .ask_async()
                .await?;
        }

        // Nothing is sent anywhere, so any token will do.
        let _token = match token {
            Some(token) => token.to_owned(),
            None => {
                scope
                    .secret(format!("token for {REGISTRY}?"), "set `SHIP_TOKEN`")
                    .ask_async()
                    .await?
            }
        };
    }

    let building = scope.step("building");
    building
        .run_async(|scope| build(scope, service.layers))
        .await?;

    let uploading = scope.step("uploading");
    uploading
        .run_async(async |scope| work(&scope, 800).await)
        .await?;

    scope.result(format_args!("{REGISTRY}/{}:{version}", service.name));
    Ok(())
}

async fn build(scope: Scope, layers: usize) -> Result<()> {
    for n in 0..layers {
        scope.progress(n, layers);
        work(&scope, 100).await?;
    }

    Ok(())
}

/// Stands in for the actual work, which ends early after Ctrl-C.
async fn work(scope: &Scope, millis: u64) -> Result<()> {
    let interrupt = scope.interrupt();

    tokio::select! {
        () = sleep(Duration::from_millis(millis)) => Ok(()),
        () = interrupt.wait_async() => bail!("interrupted"),
    }
}

const fn service(
    name: &'static str,
    version: &'static str,
    layers: usize,
    is_public: bool,
) -> Service {
    Service {
        name,
        version,
        layers,
        is_public,
    }
}
