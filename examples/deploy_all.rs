//! Many tasks at once, where one is skipped and another one fails, with what a
//! program printed, causes and a hint. Press Ctrl-C to see it stop.
//!
//! ```sh
//! cargo run --all-features --example deploy_all
//! ```

use std::process::ExitCode;
use std::time::Duration;

use because::Context;
use clap::Parser;
use fanfare::{App, AppBuilder, Errors, Exit, Flags, Scope};

/// Deploy every service.
#[derive(Parser)]
pub struct Args {
    /// How many services to deploy at once.
    #[arg(long, default_value_t = 4)]
    at_once: usize,
    #[command(flatten)]
    flags: Flags,
}

struct Service {
    name: &'static str,
    revision: u32,
    crates: usize,
    state: State,
}

#[derive(PartialEq)]
enum State {
    Fine,
    Frozen,
    Broken,
}

const SERVICES: [Service; 9] = [
    service("status", 8, 12, State::Fine),
    service("ledger", 3, 0, State::Frozen),
    service("api", 118, 30, State::Broken),
    service("web", 42, 48, State::Fine),
    service("billing", 7, 36, State::Fine),
    service("search", 64, 44, State::Fine),
    service("mailer", 15, 20, State::Fine),
    service("admin", 31, 26, State::Fine),
    service("auth", 19, 32, State::Fine),
];

const COMPILER: &str = "\
error[E0432]: unresolved import `crate::queue::Retry`
 --> api/src/jobs.rs:4:5
  |
4 | use crate::queue::Retry;
  |     ^^^^^^^^^^^^^^^^^^^ no `Retry` in `queue`

error: could not compile `api` (lib) due to 1 previous error
";

#[derive(because::Error)]
struct Error {
    message: Message,
    source: Option<Box<Source>>,
}

#[derive(because::Message)]
enum Message {
    #[message("cannot compile `{name}`")]
    Compiling { name: String },
    #[message("`cargo build --release` exited with {code}")]
    Exited { code: i32 },
    #[message("interrupted")]
    Interrupted,
}

#[derive(Debug, because::Source)]
enum Source {
    Error(Error),
}

fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    let errors = Errors::new().on(|error: &Error, report| {
        if let Message::Compiling { name } = &error.message {
            report.hint(format!("run `ship build {name}` to build it on its own"));
        }
    });

    app.flags(args.flags).errors(errors).start().run(|scope| {
        scope
            .parallel("deploy")
            .at_once(args.at_once)
            .run(SERVICES.map(|s| (s.name, s)), deploy)
            .into_result()
            .map(drop)
    })
}

fn deploy(scope: &Scope, service: Service) -> Result<(), Error> {
    if service.state == State::Frozen {
        scope.skip_task("frozen until 2027-01-04");
        return Ok(());
    }

    scope.step("building").run(|scope| build(scope, &service))?;
    scope.step("uploading").run(upload)?;

    let switching = scope.step("switching traffic");
    switching.run(|scope| work(scope, 500))?;

    scope.result(format_args!("revision {}", service.revision));
    Ok(())
}

fn build(scope: &Scope, service: &Service) -> Result<(), Error> {
    let cargo = scope.program("cargo", ["build", "--release"]).start();

    for n in 0..service.crates {
        scope.progress(n, service.crates);
        work(scope, 60)?;
    }

    if service.state == State::Broken {
        cargo.output(COMPILER);
        cargo.end(Exit::Code(101));
        return Err(Error::from(Message::Exited { code: 101 })).context(Message::Compiling {
            name: service.name.to_owned(),
        });
    }

    cargo.end(Exit::Code(0));
    Ok(())
}

fn upload(scope: &Scope) -> Result<(), Error> {
    for done in (0..24_000_000).step_by(600_000) {
        scope.progress_bytes(done, 24_000_000);
        work(scope, 25)?;
    }

    Ok(())
}

/// Stands in for the actual work, which ends early after Ctrl-C.
fn work(scope: &Scope, millis: u64) -> Result<(), Error> {
    let interrupt = scope.interrupt();

    if interrupt.wait_timeout(Duration::from_millis(millis)) {
        return Err(Error::from(Message::Interrupted));
    }

    Ok(())
}

const fn service(name: &'static str, revision: u32, crates: usize, state: State) -> Service {
    Service {
        name,
        revision,
        crates,
        state,
    }
}
