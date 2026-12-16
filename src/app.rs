//! A whole run, from setup to exit code.
//!
//! What a run needs from the outside, such as the time and the terminal, is
//! passed in as [`Outside`]. Only `native.rs` gets at the real ones, and at what
//! there is once for the whole process: the subscriber, the panic hook, Ctrl-C, and
//! the thread which redraws. `browser.rs` stands in for it where there is none of
//! that, and `hosted.rs` where an application is run in something else.

mod hosted;
#[cfg(target_family = "wasm")]
#[path = "app/browser.rs"]
mod native;
#[cfg(not(target_family = "wasm"))]
mod native;
// There is nothing to redraw it in a browser.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
mod presenter;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::iter;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{ExitCode, Termination};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;

use self::presenter::Presenter;
use crate::describe::Scope;
use crate::error::Error;
use crate::host::Host;
use crate::log::{Filter, LogLayer, Logs};
use crate::model::Level;
use crate::prompt::Keyboard;
use crate::report::{AnyError, Errors, Report};
use crate::settings::{Accent, Flags, Settings, Stream, Terminals, Verbosity};
use crate::terminal::Size;

/// The exit code of a program which was ended by Ctrl-C.
const INTERRUPTED: u8 = 130;
/// The exit code of a program which panicked.
const PANICKED: u8 = 101;

/// An application which is running, from [`start`] to its exit code.
///
/// What is reported to it is shown on stderr, along with what is logged through
/// `tracing` and `log`. [Results] are written to stdout once the task they were
/// printed in is over, and those outside of any task once everything else is. It
/// dereferences to its [`Scope`], which is what is outside of any task.
///
/// End it with [`end`], or have [`run`] do so. One which is only dropped puts the
/// terminal in order and cancels what is still running, and has no error or exit
/// code.
///
/// A clone of its [`Scope`] can outlive it. What is reported through that is then
/// ignored, and a question fails.
///
/// # How it ends
///
/// The error it ends with is shown, other than what a task already failed with.
/// The exit code is:
///
/// | When it | Exit code |
/// |---|---|
/// | ends with `Ok` | 0, or the [`ExitCode`] in it |
/// | ends with an error | 1, or the one picked with [`Report::exit_with`] |
/// | ends with an error after Ctrl-C | 130 |
/// | panics in [`run`] or [`run_async`] | 101 |
///
/// It is also 1 if results could not be written, unless whoever read them
/// stopped doing so, such as `head`.
///
/// # Ctrl-C
///
/// The first Ctrl-C only asks the application to stop. [`Parallel`] then starts
/// nothing new, and anything else can ask [`Scope::interrupt`]. The second one
/// ends the program right away, as does any once the application is over, or
/// while it [reads input itself](crate::Interactive::reads_input).
///
/// Work stops early by returning an error, so a task or step which ends with one
/// after that is cancelled, and didn't fail. What the error says is only shown
/// if the application is run with `--verbose`, whatever it is about. One which a
/// step failed with before is still a failure.
///
/// A [question](crate::Confirm) ends with an error at the first one.
///
/// # Logs
///
/// The application is heard from `info` and everything else from `warn`. The
/// [`Flags`] change the former, and `RUST_LOG` both, as in
/// `RUST_LOG=debug,hyper=off`. Use [`Scope::span`] to say which task an event is
/// from.
///
/// An application which has set up a subscriber or a logger before this keeps it.
/// Its logs are only shown if it is connected with [`AppBuilder::logs`].
///
/// This needs the `tracing01` feature, and `log04` for what is logged through
/// `log`. Both are enabled by default. Without them nothing is installed.
///
/// # Examples
///
/// ```
/// use std::io;
/// use std::process::ExitCode;
///
/// use fanfare::{App, Scope};
///
/// fn main() -> ExitCode {
///     let app = App::builder("ship").start();
///     let result = build(&app);
///     app.end(result)
/// }
///
/// fn build(scope: &Scope) -> io::Result<()> {
///     let step = scope.step("building");
///     step.result("3 files");
///     step.ok();
///     Ok(())
/// }
/// ```
///
/// [Results]: crate::List
/// [`Parallel`]: crate::Parallel
/// [`end`]: App::end
/// [`run_async`]: App::run_async
/// [`run`]: App::run
/// [`start`]: AppBuilder::start
#[must_use = "the application is over once this is dropped"]
pub struct App {
    scope: Scope,
    presenter: Arc<Presenter>,
    /// Where logs go, unless that is the same for the whole process.
    logs: Logs,
    /// Stops what was started for the run when dropped.
    _installed: Option<native::Installed>,
}

impl App {
    /// Name the application, which is usually what its program is called.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::App;
    ///
    /// let app = App::builder(env!("CARGO_PKG_NAME")).start();
    /// # drop(app);
    /// ```
    pub fn builder(name: impl Into<String>) -> AppBuilder {
        let name = name.into();

        AppBuilder {
            crates: vec![name.clone()],
            name,
            accent: Accent::default(),
            flags: Flags::default(),
            errors: Errors::new(),
            logs: None,
            host: None,
        }
    }

    /// Run `body` as all that is left of this, and give the exit code to end the
    /// program with.
    ///
    /// This is [`App::end`] with what `body` returns. One which panics ends the
    /// application as well, with an exit code of its own.
    ///
    /// # Examples
    ///
    /// An async runtime can be started in it:
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::{App, Error, Scope};
    ///
    /// async fn deploy(scope: &Scope) -> Result<(), Error> {
    ///     scope.step("uploading").ok();
    ///     Ok(())
    /// }
    ///
    /// fn main() -> ExitCode {
    ///     let app = App::builder("ship").start();
    ///     app.run(|scope| futures_executor::block_on(deploy(scope)))
    /// }
    /// # mod futures_executor {
    /// #     pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    /// #         use futures_util::FutureExt;
    /// #         future.now_or_never().unwrap()
    /// #     }
    /// # }
    /// ```
    #[must_use = "the program is to end with the exit code"]
    pub fn run<T, E, M>(self, body: impl FnOnce(&Scope) -> Result<T, E>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let result = {
            let _entered = self.logs.enter();
            catch_unwind(AssertUnwindSafe(|| body(&self)))
        };

        self.finish(result)
    }

    /// Run the future `body` returns as all that is left of this, and give the
    /// exit code to end the program with.
    ///
    /// This is [`App::run`] for a `main` which is already run by an async
    /// runtime. Any will do. The application is over if this is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::{App, Error, Scope};
    ///
    /// async fn deploy(scope: Scope) -> Result<(), Error> {
    ///     scope.step("uploading").ok();
    ///     Ok(())
    /// }
    ///
    /// // This is `main` with an attribute such as `#[tokio::main]`.
    /// async fn start() -> ExitCode {
    ///     App::builder("ship").start().run_async(deploy).await
    /// }
    /// ```
    #[must_use = "the program is to end with the exit code"]
    pub async fn run_async<T, E, M, F>(self, body: impl FnOnce(Scope) -> F) -> ExitCode
    where
        F: Future<Output = Result<T, E>>,
        T: Termination,
        E: AnyError<M>,
    {
        let future = catch_unwind(AssertUnwindSafe(|| {
            let _entered = self.logs.enter();
            self.logs.follow(body(self.scope.clone()))
        }));

        let result = match future {
            Ok(future) => AssertUnwindSafe(future).catch_unwind().await,
            Err(panic) => Err(panic),
        };

        self.finish(result)
    }

    /// End this by how it went, and give the exit code to end the program with.
    ///
    /// What is still running is cancelled, the error is shown, and results are
    /// written.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::fs;
    /// use std::process::ExitCode;
    ///
    /// use fanfare::App;
    ///
    /// let app = App::builder("ship").start();
    /// let result = app.step("reading").end(fs::read("not/there"));
    /// assert_eq!(app.end(result.map(drop)), ExitCode::FAILURE);
    /// ```
    #[must_use = "the program is to end with the exit code"]
    pub fn end<T, E, M>(self, result: Result<T, E>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        self.finish(Ok(result))
    }
}

impl Deref for App {
    type Target = Scope;

    fn deref(&self) -> &Scope {
        &self.scope
    }
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App").finish_non_exhaustive()
    }
}

/// An [`App`] which is about to be started, see [`App::builder`].
///
/// # Examples
///
/// ```
/// use fanfare::{Accent, App};
///
/// let app = App::builder("ship").accent(Accent::Magenta).start();
/// # drop(app);
/// ```
#[must_use = "nothing is done until this is started"]
pub struct AppBuilder {
    name: String,
    accent: Accent,
    flags: Flags,
    errors: Errors,
    crates: Vec<String>,
    logs: Option<LogLayer>,
    host: Option<Arc<dyn Host>>,
}

impl AppBuilder {
    /// Set the colour which sets the application apart from others.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Accent, App};
    ///
    /// let app = App::builder("ship").accent(Accent::Magenta).start();
    /// # drop(app);
    /// ```
    pub fn accent(mut self, accent: Accent) -> Self {
        self.accent = accent;
        self
    }

    /// Pass on what the person running the application asked for.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{App, Flags};
    ///
    /// let mut flags = Flags::default();
    /// flags.verbose = std::env::args().any(|arg| arg == "--verbose");
    ///
    /// let app = App::builder("ship").flags(flags).start();
    /// # drop(app);
    /// ```
    pub fn flags(mut self, flags: Flags) -> Self {
        self.flags = flags;
        self
    }

    /// Say what is known about the errors of the application, for hints and exit
    /// codes.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::{App, Errors};
    ///
    /// #[derive(Debug)]
    /// struct NoConfig;
    ///
    /// impl std::fmt::Display for NoConfig {
    ///     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    ///         f.write_str("there is no `ship.toml`")
    ///     }
    /// }
    ///
    /// impl std::error::Error for NoConfig {}
    ///
    /// let errors = Errors::new().on(|_: &NoConfig, report| {
    ///     report.hint("run `ship init` to make one");
    ///     report.exit_with(2);
    /// });
    ///
    /// let app = App::builder("ship").errors(errors).start();
    /// let code = app.end(Err::<(), _>(NoConfig));
    /// assert_eq!(code, ExitCode::from(2));
    /// ```
    pub fn errors(mut self, errors: Errors) -> Self {
        self.errors = errors;
        self
    }

    /// Name more crates which are a part of the application, other than the one
    /// with the same name.
    ///
    /// What they log is shown as its own, and not as that of a dependency.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::App;
    ///
    /// let app = App::builder("ship")
    ///     .crates(["ship-image", "ship-config"])
    ///     .start();
    /// # drop(app);
    /// ```
    #[cfg(feature = "tracing01")]
    pub fn crates(mut self, crates: impl IntoIterator<Item: Into<String>>) -> Self {
        self.crates.extend(crates.into_iter().map(Into::into));
        self
    }

    /// Take in what is logged through `layer`, which the application has put in a
    /// subscriber of its own.
    ///
    /// No subscriber or logger is installed then, and neither the [`Flags`] nor
    /// `RUST_LOG` have a say in what is logged.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{App, LogLayer};
    /// use tracing_subscriber::filter::LevelFilter;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let layer = LogLayer::new();
    ///
    /// tracing_subscriber::registry()
    ///     .with(layer.clone().with_filter(LevelFilter::INFO))
    ///     .init();
    ///
    /// let app = App::builder("ship").logs(&layer).start();
    /// # drop(app);
    /// ```
    #[cfg(feature = "tracing01")]
    pub fn logs(mut self, layer: &LogLayer) -> Self {
        self.logs = Some(layer.clone());
        self
    }

    /// Run in something other than this process, see [`Host`].
    #[doc(hidden)]
    pub fn host(mut self, host: Arc<dyn Host>) -> Self {
        self.host = Some(host);
        self
    }

    /// Whether what is running will be redrawn in place once started, see
    /// [`Scope::is_live`].
    ///
    /// Pass on the [`flags`](AppBuilder::flags) first. This looks at the terminal
    /// and the environment as [`start`](AppBuilder::start) does, without starting
    /// anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::App;
    ///
    /// let builder = App::builder("ship");
    ///
    /// if !builder.is_live() {
    ///     println!("progress is printed as lines");
    /// }
    ///
    /// let app = builder.start();
    /// # drop(app);
    /// ```
    pub fn is_live(&self) -> bool {
        self.look().live
    }

    /// Whether what the application writes to `stream` itself is to be coloured,
    /// such as its help. See [`Scope::is_colored`].
    ///
    /// Pass on the [`flags`](AppBuilder::flags) first. This looks at the terminal
    /// and the environment as [`start`](AppBuilder::start) does, without starting
    /// anything.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{App, Stream};
    ///
    /// let builder = App::builder("ship");
    ///
    /// if builder.is_colored(Stream::Stdout) {
    ///     println!("\x1b[1mUsage:\x1b[0m ship <service>");
    /// } else {
    ///     println!("Usage: ship <service>");
    /// }
    /// ```
    pub fn is_colored(&self, stream: Stream) -> bool {
        self.look().is_colored(stream)
    }

    /// The settings a run started from this would have.
    fn look(&self) -> Settings {
        let (env, terminals) = match &self.host {
            Some(host) => hosted::surroundings(host),
            None => native::surroundings(),
        };

        self.settle(&env, terminals)
    }

    fn settle(&self, env: &EnvFn, terminals: Terminals) -> Settings {
        Settings::new(&self.name, self.accent, &self.flags, env, terminals)
    }

    /// Start the application.
    ///
    /// This is to be called once, from `main`. It looks at the terminal and the
    /// environment, and from here on takes in what is logged, the message of a
    /// panic, and Ctrl-C. Nothing else in fanfare installs something for the whole
    /// process.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::{App, Error};
    ///
    /// let app = App::builder("ship").start();
    /// app.step("building").ok();
    /// assert_eq!(app.end(Ok::<_, Error>(())), ExitCode::SUCCESS);
    /// ```
    pub fn start(mut self) -> App {
        if let Some(host) = self.host.take() {
            let (mut app, filter) = App::new(self, hosted::outside(&host));
            app.logs = hosted::install(&host, &app.presenter, filter);
            return app;
        }

        let (mut app, filter) = App::new(self, native::outside());
        app._installed = Some(native::install(&app.presenter, filter));
        app
    }
}

impl fmt::Debug for AppBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppBuilder")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What a run needs from the outside.
struct Outside {
    terminals: Terminals,
    env: Box<EnvFn>,
    /// The time since the start of the run.
    clock: Box<dyn Fn() -> Duration + Send + Sync>,
    stderr_size: Box<SizeFn>,
    stdout_size: Box<SizeFn>,
    stderr: Box<dyn Write + Send>,
    stdout: Box<dyn Write + Send>,
    /// What the user answers with, or `None` if nobody can be asked.
    keyboard: Option<Box<dyn Keyboard>>,
    /// What this comes from, unless it is this process.
    host: Option<Arc<dyn Host>>,
}

type EnvFn = dyn Fn(&str) -> Option<OsString>;
type SizeFn = dyn Fn() -> Option<Size> + Send + Sync;

impl App {
    /// Set up a run which leaves the process alone. Nothing is logged until the
    /// filter is in place. There is none if the application takes in logs itself.
    fn new(mut builder: AppBuilder, outside: Outside) -> (Self, Option<Filter>) {
        let logs = builder.logs.take();
        let env = &outside.env;
        let settings = builder.settle(env, outside.terminals);

        let level = match settings.verbosity {
            Verbosity::Quiet => Level::Warn,
            Verbosity::Normal | Verbosity::Verbose => Level::Info,
            Verbosity::Debug => Level::Debug,
            Verbosity::Trace => Level::Trace,
        };

        let filter = logs.is_none().then(|| {
            let directives = env("RUST_LOG");
            let directives = directives.as_ref().map(|value| value.to_string_lossy());
            Filter::new(&builder.crates, level, directives.as_deref())
        });

        let presenter = Arc::new(Presenter::new(builder, settings, outside));

        if let Some(layer) = logs {
            layer.connect(Arc::downgrade(&presenter) as _);
        }

        let app = Self {
            scope: Scope::new(presenter.clone()),
            presenter,
            logs: Logs::default(),
            _installed: None,
        };

        (app, filter)
    }

    fn finish<T, E, M>(self, result: Result<Result<T, E>, Box<dyn Any + Send>>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let (is_written, code) = match result {
            Ok(Ok(value)) => {
                let is_written = self.presenter.finish(None);
                (is_written, value.report())
            }
            Ok(Err(error)) => {
                let (report, code) = self.report(&error);
                (self.presenter.finish(Some(report)), code)
            }
            // NB: The message was shown when it happened.
            Err(_) => (self.presenter.finish(None), ExitCode::from(PANICKED)),
        };

        if !is_written && code == ExitCode::SUCCESS {
            return ExitCode::FAILURE;
        }

        code
    }

    /// Take apart the error the run ends with, and pick the exit code for it.
    fn report<M>(&self, error: &impl AnyError<M>) -> (Report, ExitCode) {
        let mut report = self.presenter.errors().report(error);
        let mut is_interrupted = self.presenter.interrupt().is_set();

        let causes = iter::successors(Some(error.as_error()), |error| error.source());

        for own in causes.filter_map(|error| error.downcast_ref::<Error>()) {
            is_interrupted |= own.is_interrupted();

            if own.is_told() {
                report.already_shown();
            }
        }

        let code = match report.exit_code() {
            _ if is_interrupted => ExitCode::from(INTERRUPTED),
            Some(code) => ExitCode::from(code),
            None => ExitCode::FAILURE,
        };

        (report, code)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.presenter.finish(None);
    }
}
