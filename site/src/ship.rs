//! An application which is run on the page, built with fanfare as any other is.
//! Its work is only made up of waiting, which a browser can do in a future.

mod deploy;

use std::pin::pin;
use std::process::ExitCode;

use fanfare::{App, AppBuilder, Errors, Flags, Scope};
use futures_util::future::{Either, select};
use gloo_timers::future::TimeoutFuture;

use self::deploy::deploy;

/// What each of the services goes through, as it is shown next to the terminal.
pub const CODE: &str = include_str!("ship/deploy.rs");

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

const SERVICES: [Service; 4] = [
    service("auth", 19, 24, State::Fine),
    service("jobs", 3, 0, State::Frozen),
    service("api", 118, 30, State::Broken),
    service("web", 42, 48, State::Fine),
];

const CARGO: &str = "    Finished `release` profile [optimized]\n";

const COMPILER: &str = "\
error: cannot find type `Retry`
 --> api/src/jobs.rs:4:5
";

#[derive(because::Error)]
struct Error {
    message: Message,
    source: Option<Box<Source>>,
}

#[derive(because::Message)]
enum Message {
    #[message("cannot build `{name}`")]
    Building { name: String },
    #[message("`cargo` exited with {code}")]
    Exited { code: i32 },
    #[message("interrupted")]
    Interrupted,
}

#[derive(Debug, because::Source)]
enum Source {
    Error(Error),
}

type Result<T = (), E = Error> = std::result::Result<T, E>;

impl Error {
    fn building(name: &str) -> Self {
        Self {
            message: Message::Building {
                name: name.to_owned(),
            },
            source: Some(Box::new(Source::Error(Self::from(Message::Exited {
                code: 101,
            })))),
        }
    }
}

/// Start `ship` as `app`, which [`run`] then goes on with.
pub fn start(app: AppBuilder, flags: Flags) -> App {
    let errors = Errors::new().on(|error: &Error, report| {
        if let Message::Building { name } = &error.message {
            report.hint(format!("run `ship build {name}` to try again"));
        }
    });

    app.flags(flags).errors(errors).start()
}

/// Run `ship deploy`.
pub async fn run(app: App) -> ExitCode {
    app.run_async(deploy_all).await
}

async fn deploy_all(scope: Scope) -> Result<(), fanfare::Error> {
    scope
        .parallel("deploy")
        .at_once(2)
        .run_async(SERVICES.map(|s| (s.name, s)), deploy)
        .await
        .into_result()
        .map(drop)
}

async fn upload(scope: Scope) -> Result {
    for done in (0..24_000_000).step_by(600_000) {
        scope.progress_bytes(done, 24_000_000);
        work(&scope, 25).await?;
    }

    Ok(())
}

async fn restart(scope: Scope) -> Result {
    work(&scope, 500).await
}

/// Stands in for the actual work, which ends early after Ctrl-C.
async fn work(scope: &Scope, millis: u32) -> Result {
    let interrupt = scope.interrupt();

    match select(TimeoutFuture::new(millis), pin!(interrupt.wait_async())).await {
        Either::Left(..) => Ok(()),
        Either::Right(..) => Err(Error::from(Message::Interrupted)),
    }
}

const fn service(name: &'static str, revision: u32, crates: usize, state: State) -> Service {
    Service {
        name,
        revision,
        crates,
        state,
    }
}
