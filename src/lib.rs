//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/fanfare-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/fanfare)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/fanfare.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/fanfare)
//! [<img alt="site" src="https://img.shields.io/badge/site-fanfare-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/fanfare/)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-fanfare-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/fanfare)
//! [<img alt="manual" src="https://img.shields.io/badge/manual-fanfare-b01e4f?style=for-the-badge&logo=mdbook&logoColor=white" height="20">](https://udoprog.github.io/fanfare/#/manual/)
//!
//! **fanfare** is an opinionated framework for command-line applications. You
//! describe what your program is doing: the tasks it runs, the steps they take,
//! how far along they are and how they ended. Fanfare takes care of how that
//! looks, from live progress in a terminal to plain lines in CI.
//!
//! Logs from `tracing` and `log`, warnings, errors and hints all become part of
//! the same output, including those from your dependencies. Every application
//! built with fanfare shares the same look and feel, and it gets better as the
//! library does.
//!
//! **[Read the manual][manual]** for every concept in full, or look at the
//! [examples].
//!
//! <br>
//!
//! ## Getting started
//!
//! ```sh
//! cargo add fanfare
//! ```
//!
//! This is a whole application, called `ship`:
//!
//! ```
//! use std::process::ExitCode;
//! use std::time::Duration;
//! use std::{io, thread};
//!
//! use fanfare::{App, List, Parallel};
//!
//! fn deploy(service: &str) -> io::Result<()> {
//!     fanfare::step("uploading", || {
//!         for layer in 1..=5 {
//!             fanfare::progress(layer, 5);
//!             // This stands in for the work.
//!             thread::sleep(Duration::from_millis(50));
//!         }
//!
//!         fanfare::result("5 layers");
//!         io::Result::Ok(())
//!     })?;
//!
//!     if service == "docs" {
//!         fanfare::skip("migrating", "no database");
//!     }
//!
//!     tracing::warn!(days = 6, "certificate expires soon");
//!     Ok(())
//! }
//!
//! fn main() -> ExitCode {
//!     App::builder("ship").start().run(|_| {
//!         let services = ["api", "docs"];
//!
//!         Parallel::new("deploy")
//!             .run(services.map(|name| (name, name)), |_, service| deploy(service))
//!             .into_result()?;
//!
//!         List::new(services.map(|name| format!("https://{name}.example.com"))).print();
//!         Ok::<_, fanfare::Error>(())
//!     })
//! }
//! ```
//!
//! In a terminal what runs is redrawn in place until it is done. Anywhere else,
//! such as in CI, it prints lines like these:
//!
//! ```text
//! ✓   0.2s api  uploading · 5 layers
//! ✓   0.2s docs uploading · 5 layers
//! !   warn api  certificate expires soon  days=6
//! ○        docs migrating · skipped: no database
//! ✓   0.2s api  deploy 1/2
//! !   warn docs certificate expires soon  days=6
//! ✓   0.2s docs deploy 2/2
//! https://api.example.com
//! https://docs.example.com
//! ```
//!
//! The last two are what the command was run for. They go to stdout, and
//! everything else to stderr.
//!
//! <br>
//!
//! ## Concepts
//!
//! * A **step** is a part of the work, and can have steps of its own. [`step()`]
//!   runs a closure as one and [`step_async()`] a future. It fails if that returns
//!   an error. A program which does one thing needs nothing else.
//! * A **task** succeeds or fails by itself, and a **group** is a command and the
//!   tasks it is made of. [`Parallel`] runs a task for each of many items. An
//!   application with a scheduler of its own starts and ends them by hand with
//!   [`Group`], and a command which keeps running, such as a server, is a
//!   [`Watch`].
//! * **Feedback** is about the step or task which is running, wherever in your code
//!   it is given: [`activity()`], [`progress()`], [`output()`], [`warning()`],
//!   [`hint()`] and more. Use [`inherit()`] to bring that along to a thread of your
//!   own, and [`inherit_async()`] to a future you spawn.
//! * An **outcome** is how a step or task ended: ok, failed, skipped with a reason
//!   (see [`skip()`] and [`skip_task()`]), or cancelled. [`result()`] adds what
//!   came out of it in a few words.
//! * A **result** is what the command was run for, and goes to stdout: a [`List`],
//!   a [`Table`] or a [`Diff`].
//! * A **diagnostic** is a finding about something the user can fix, such as that
//!   of a linter. See [`Diagnostic`].
//! * A **question** is for the user to answer: [`Confirm`], [`Input`] or
//!   [`Secret`]. Other tasks go on behind it. Without a terminal, such as in CI, it
//!   fails and says what to do instead. [`interactive()`] leaves the terminal to a
//!   program, such as an editor.
//!
//! [`App`] ties it all together. It takes in logs, shows the error the program
//! ends with and picks the [exit code][`App`]. Any type of error will do, and
//! [`Errors`] is where you add hints and exit codes to yours.
//!
//! The first Ctrl-C asks your code to stop, which it finds out from [`Interrupt`],
//! and what then ends with an error is cancelled. The second one ends the program.
//!
//! No async runtime is needed, and any will do.
//!
//! <br>
//!
//! ## Settings
//!
//! An application picks its name and an [`Accent`] colour. The rest is up to the
//! person running it, through [`Flags`] and the environment:
//!
//! | Flag | Variable | What it does |
//! |---|---|---|
//! | `--color <WHEN>` | `SHIP_COLOR` | Use colour: `auto`, `always` or `never`. |
//! | `--plain` | `SHIP_PLAIN` | Don't redraw anything, as outside of a terminal. |
//! | `--quiet`, `--verbose`, `--debug`, `--trace` | | Show less or more. |
//! | | `RUST_LOG` | Which logs to show, such as `debug,hyper=off`. |
//!
//! `SHIP` is the name of the application. For colour the first of these which is
//! there decides:
//!
//! 1. The flag.
//! 2. The variable of the application.
//! 3. `NO_COLOR`.
//! 4. `CLICOLOR_FORCE` or `FORCE_COLOR`.
//! 5. Whether it is written to a terminal, other than one with `TERM=dumb`.
//!
//! `RUST_LOG` wins over the flags for the logs it is about. The details are in
//! [`Flags`].
//!
//! <br>
//!
//! ## Testing
//!
//! Tests ask for what was described, and not for how it looks. [`testing::record`]
//! runs something and returns that:
//!
//! ```
//! use std::io;
//!
//! use fanfare::testing::{self, Outcome};
//!
//! fn publish(is_public: bool) -> io::Result<()> {
//!     fanfare::step("publishing", || {
//!         if !is_public {
//!             fanfare::skip("uploading", "not public");
//!         }
//!
//!         Ok(())
//!     })
//! }
//!
//! let (result, described) = testing::record(|_| publish(false));
//! assert!(result.is_ok());
//!
//! let step = described.task("publishing").step("uploading");
//! assert_eq!(step.outcome(), Outcome::Skipped("not public"));
//! ```
//!
//! Where the code asks a question, give the answer with
//! [`Recorder::answer`][testing::Recorder::answer].
//!
//! <br>
//!
//! ## Features
//!
//! These are enabled by default:
//!
//! * `tracing01`: takes in what is logged through [`tracing`] 0.1.
//! * `log04`: takes in what is logged through [`log`] 0.4. Enables `tracing01`.
//!
//! Leave them out with `default-features = false`. No logs are taken in then, the
//! crates they need aren't built, and everything else works the same.
//!
//! These are not:
//!
//! * `anyhow`: lets [`Errors`] find the context of an [`anyhow::Error`][anyhow].
//!   Enable it if you give errors of your own to its `context`, or their hints and
//!   exit codes are missed.
//! * `clap`: makes [`Flags`] a set of arguments which can be flattened into those of
//!   an application which uses [clap]. Without it, set the fields yourself.
//!
//! <br>
//!
//! ## What to rely on
//!
//! Semantic versioning covers the API, and not the look. Any release can change
//! what is shown in a terminal or written to stderr, so don't parse that, and don't
//! compare it in tests.
//!
//! A program which reads the output of another should read its stdout. When that
//! isn't a terminal a [`List`] is one item on each line, a [`Diff`] is a patch which
//! `git apply` takes, and nothing is cut off to make it fit. A [`Table`] is still
//! laid out for people. There is no colour in any of it, unless that was asked for.
//!
//! [anyhow]: https://docs.rs/anyhow/latest/anyhow/struct.Error.html
//! [clap]: https://docs.rs/clap
//! [examples]: https://github.com/udoprog/fanfare/tree/main/examples
//! [`log`]: https://docs.rs/log/0.4
//! [`tracing`]: https://docs.rs/tracing/0.1
//! [manual]: https://udoprog.github.io/fanfare/#/manual/

mod app;
mod describe;
mod diagnostic;
mod error;
#[doc(hidden)]
pub mod host;
mod line;
#[cfg(feature = "tracing01")]
mod log;
#[cfg(not(feature = "tracing01"))]
#[path = "log/off.rs"]
mod log;
mod model;
mod output;
mod parallel;
mod prompt;
mod render;
mod report;
mod settings;
mod terminal;
pub mod testing;
mod watch;

pub use self::app::{App, AppBuilder};
pub use self::describe::{
    Group, Scope, Step, Task, Warning, activity, bytes, hint, inherit, inherit_async, output,
    progress, progress_bytes, result, skip, skip_task, step, step_async, warning,
};
pub use self::diagnostic::{Diagnostic, Severity};
pub use self::error::Error;
#[cfg(feature = "tracing01")]
pub use self::log::LogLayer;
pub use self::output::{Cell, Diff, List, Printable, Table};
pub use self::parallel::{Interrupt, Outcome, Outcomes, Parallel};
pub use self::prompt::{Confirm, Input, Interactive, Secret, interactive, interactive_async};
pub use self::report::{AnyError, Errors, Report};
pub use self::settings::{Accent, ColorChoice, Flags};
pub use self::watch::Watch;

/// Runs the examples in the manual.
#[cfg(all(doctest, feature = "anyhow", feature = "clap", feature = "log04"))]
mod manual {
    #[doc = include_str!("../manual/README.md")]
    mod readme {}
    #[doc = include_str!("../manual/getting-started.md")]
    mod getting_started {}
    #[doc = include_str!("../manual/tasks.md")]
    mod tasks {}
    #[doc = include_str!("../manual/feedback.md")]
    mod feedback {}
    #[doc = include_str!("../manual/parallel.md")]
    mod parallel {}
    #[doc = include_str!("../manual/errors.md")]
    mod errors {}
    #[doc = include_str!("../manual/logs.md")]
    mod logs {}
    #[doc = include_str!("../manual/results.md")]
    mod results {}
    #[doc = include_str!("../manual/diagnostics.md")]
    mod diagnostics {}
    #[doc = include_str!("../manual/questions.md")]
    mod questions {}
    #[doc = include_str!("../manual/watching.md")]
    mod watching {}
    #[doc = include_str!("../manual/testing.md")]
    mod testing {}
    #[doc = include_str!("../manual/settings.md")]
    mod settings {}
    #[doc = include_str!("../manual/look.md")]
    mod look {}
}
