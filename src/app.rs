//! A whole run, from setup to exit code.
//!
//! What a run needs from the outside, such as the time and the terminal, is
//! passed in as [`Outside`]. Only `native.rs` gets at the real ones, and at what
//! there is once for the whole process: the default sink, the subscriber, the
//! panic hook, Ctrl-C, and the thread which redraws. `browser.rs` stands in for
//! it where there is none of that, and `hosted.rs` where an application is run in
//! something else.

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
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{ExitCode, Termination};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::FutureExt;
use tracing_core::dispatcher::{self, DefaultGuard, Dispatch};

use self::presenter::Presenter;
use crate::describe::inherit_async;
use crate::error::Error;
use crate::host::{self, Host};
use crate::log::Filter;
use crate::model::{Current, Entered, Level};
use crate::prompt::Keyboard;
use crate::report::{AnyError, Errors, Report};
use crate::settings::{Accent, Flags, Settings, Terminals, Verbosity};
use crate::terminal::Size;

/// The exit code of a program which was ended by Ctrl-C.
const INTERRUPTED: u8 = 130;
/// The exit code of a program which panicked.
const PANICKED: u8 = 101;

/// An application, which is run from setup to exit code.
///
/// While it runs, what it describes is shown on stderr, along with what is
/// logged through `tracing` and `log`. [Results] are written to stdout once
/// everything else is over.
///
/// # How it ends
///
/// The error the body returns is shown, other than what a task already failed
/// with. The exit code is:
///
/// | When the body | Exit code |
/// |---|---|
/// | returns `Ok` | 0, or the [`ExitCode`] it returns |
/// | returns an error | 1, or the one picked with [`Report::exit_with`] |
/// | returns an error after Ctrl-C | 130 |
/// | panics | 101 |
///
/// It is also 1 if results could not be written, unless whoever read them
/// stopped doing so, such as `head`.
///
/// # Ctrl-C
///
/// The first Ctrl-C only asks the application to stop. [`Parallel`] then starts
/// nothing new, and anything else can ask [`Interrupt::current`]. The second one
/// ends the program right away.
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
/// `RUST_LOG=debug,hyper=off`. An application which has set up a subscriber or a
/// logger before this keeps it, see [`LogLayer`].
///
/// # Examples
///
/// ```
/// use std::io;
/// use std::process::ExitCode;
///
/// use fanfare::App;
///
/// fn main() -> ExitCode {
///     App::new("ship").run(|| {
///         fanfare::step("building", || {
///             fanfare::result("3 files");
///             io::Result::Ok(())
///         })
///     })
/// }
/// ```
///
/// [Results]: crate::List
/// [`Interrupt::current`]: crate::Interrupt::current
/// [`LogLayer`]: crate::LogLayer
/// [`Parallel`]: crate::Parallel
#[must_use = "nothing is done until this is run"]
pub struct App {
    name: String,
    accent: Accent,
    flags: Flags,
    errors: Errors,
    crates: Vec<String>,
}

impl App {
    /// Name the application, which is usually what its program is called.
    ///
    /// # Examples
    ///
    /// ```
    /// let app = fanfare::App::new(env!("CARGO_PKG_NAME"));
    /// # drop(app);
    /// ```
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();

        Self {
            crates: vec![name.clone()],
            name,
            accent: Accent::default(),
            flags: Flags::default(),
            errors: Errors::new(),
        }
    }

    /// Set the colour which sets the application apart from others.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Accent, App};
    ///
    /// let app = App::new("ship").accent(Accent::Magenta);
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
    /// let app = App::new("ship").flags(flags);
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
    /// let code = App::new("ship").errors(errors).run(|| Err::<(), _>(NoConfig));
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
    /// let app = fanfare::App::new("ship").crates(["ship-image", "ship-config"]);
    /// # drop(app);
    /// ```
    pub fn crates(mut self, crates: impl IntoIterator<Item: Into<String>>) -> Self {
        self.crates.extend(crates.into_iter().map(Into::into));
        self
    }

    /// Run `body`, and give the exit code to end the program with.
    ///
    /// This is to be called once, from `main`. A `body` which panics ends the run
    /// as well, so that nothing is left on the terminal.
    ///
    /// # Examples
    ///
    /// An async runtime can be started in it:
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::App;
    ///
    /// async fn deploy() -> Result<(), fanfare::Error> {
    ///     Ok(())
    /// }
    ///
    /// fn main() -> ExitCode {
    ///     App::new("ship").run(|| futures_executor::block_on(deploy()))
    /// }
    /// # mod futures_executor {
    /// #     pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    /// #         use futures_util::FutureExt;
    /// #         future.now_or_never().unwrap()
    /// #     }
    /// # }
    /// ```
    #[must_use = "the program is to end with the exit code"]
    pub fn run<T, E, M>(self, body: impl FnOnce() -> Result<T, E>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        Run::install(self).run(body)
    }

    /// Run a future, and give the exit code to end the program with.
    ///
    /// This is [`App::run`] for a `main` which is already run by an async
    /// runtime. Any will do. The run is over if this is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::process::ExitCode;
    ///
    /// use fanfare::App;
    ///
    /// async fn deploy() -> Result<(), fanfare::Error> {
    ///     Ok(())
    /// }
    ///
    /// // This is `main` with an attribute such as `#[tokio::main]`.
    /// async fn start() -> ExitCode {
    ///     App::new("ship").run_async(deploy()).await
    /// }
    /// ```
    #[must_use = "the program is to end with the exit code"]
    pub async fn run_async<T, E, M>(self, body: impl Future<Output = Result<T, E>>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        Run::install(self).run_async(body).await
    }
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App")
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

/// A run which is set up. It is over once this is dropped.
struct Run {
    presenter: Arc<Presenter>,
    /// Where logs go, unless that is the same for the whole process.
    dispatch: Option<Dispatch>,
    /// Stops what was started for the run when dropped.
    _installed: Option<native::Installed>,
}

impl Run {
    /// Set up a run in this process, or in what stands in for it.
    fn install(app: App) -> Self {
        if let Some(host) = host::for_run() {
            let (mut run, filter) = Self::new(app, hosted::outside(&host));
            run.dispatch = Some(hosted::install(&host, &run.presenter, filter));
            return run;
        }

        let (mut run, filter) = Self::new(app, native::outside());
        run._installed = Some(native::install(&run.presenter, filter));
        run
    }

    /// Set up a run which leaves the process alone. Nothing is logged until the
    /// filter is in place.
    fn new(app: App, outside: Outside) -> (Self, Filter) {
        let env = &outside.env;
        let settings = Settings::new(&app.name, app.accent, &app.flags, env, outside.terminals);

        let level = match settings.verbosity {
            Verbosity::Quiet => Level::Warn,
            Verbosity::Normal | Verbosity::Verbose => Level::Info,
            Verbosity::Debug => Level::Debug,
            Verbosity::Trace => Level::Trace,
        };

        let directives = env("RUST_LOG");
        let directives = directives.as_ref().map(|value| value.to_string_lossy());
        let filter = Filter::new(&app.crates, level, directives.as_deref());

        let run = Self {
            presenter: Arc::new(Presenter::new(app, &settings, outside)),
            dispatch: None,
            _installed: None,
        };

        (run, filter)
    }

    fn enter(&self) -> (Entered, Option<DefaultGuard>) {
        (
            Current::new(self.presenter.clone(), None).enter(),
            self.dispatch.as_ref().map(dispatcher::set_default),
        )
    }

    fn run<T, E, M>(self, body: impl FnOnce() -> Result<T, E>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let result = {
            let _entered = self.enter();
            catch_unwind(AssertUnwindSafe(body))
        };

        self.end(result)
    }

    async fn run_async<T, E, M>(self, body: impl Future<Output = Result<T, E>>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let body = {
            let _entered = self.enter();
            inherit_async(body)
        };

        let result = AssertUnwindSafe(body).catch_unwind().await;
        self.end(result)
    }

    fn end<T, E, M>(self, result: Result<Result<T, E>, Box<dyn Any + Send>>) -> ExitCode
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

/// What asks the user something where there is no run.
pub(crate) fn alone() -> Current {
    static ALONE: LazyLock<Arc<Presenter>> = LazyLock::new(|| {
        let (app, outside) = (App::new(""), native::outside());
        let (env, terminals) = (&outside.env, outside.terminals);
        let settings = Settings::new(&app.name, app.accent, &app.flags, env, terminals);
        Arc::new(Presenter::new(app, &settings, outside))
    });

    Current::new(ALONE.clone(), None)
}

impl Drop for Run {
    fn drop(&mut self) {
        self.presenter.finish(None);
    }
}
