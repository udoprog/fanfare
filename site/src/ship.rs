//! An application which is run on the page, built with fanfare as any other is.
//! Its work is only made up of waiting, which a browser can do in a future.

mod deploy;

use std::pin::pin;
use std::process::ExitCode;

use fanfare::{AppBuilder, Errors, Flags, Interrupt, Parallel};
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

/// Run `ship deploy` as `app`, where `started` gets what Ctrl-C sets.
pub async fn run(app: AppBuilder, flags: Flags, started: impl FnOnce(Interrupt)) -> ExitCode {
    let errors = Errors::new().on(|error: &Error, report| {
        if let Message::Building { name } = &error.message {
            report.hint(format!("run `ship build {name}` to try again"));
        }
    });

    let body = async |_| {
        started(Interrupt::current());

        Parallel::new("deploy")
            .at_once(2)
            .run_async(SERVICES.map(|s| (s.name, s)), |_, service| deploy(service))
            .await
            .into_result()
            .map(drop)
    };

    app.flags(flags)
        .errors(errors)
        .start()
        .run_async(body)
        .await
}

async fn upload() -> Result {
    for done in (0..24_000_000).step_by(600_000) {
        fanfare::progress_bytes(done, 24_000_000);
        work(25).await?;
    }

    Ok(())
}

/// Stands in for the actual work, which ends early after Ctrl-C.
async fn work(millis: u32) -> Result {
    let interrupt = Interrupt::current();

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
