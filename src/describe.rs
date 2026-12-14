//! What applications call to say what they are doing.

use std::error;
use std::fmt::{self, Write};
use std::future;
use std::iter;
use std::mem;
use std::ops::Deref;
use std::pin::{Pin, pin};
use std::task::{Context, Poll};
use std::time::Duration;

use crate::diagnostic::Diagnostic;
use crate::error::Error;
use crate::host;
use crate::line::format_bytes;
use crate::log::{self, Logs};
use crate::model::{
    self, Change, Current, Entered, Feedback, GroupId, NodeId, Outcome, Progress, Unit,
};
use crate::output::Printable;
use crate::parallel::{Interrupt, Parallel};
use crate::report::{AnyError, Errors};
use crate::watch::Watch;

/// Run a step of what is currently going on.
///
/// Returns what `body` does. The step fails if that is an error, and is
/// cancelled if `body` panics or if the error comes [after Ctrl-C]. Steps which
/// are run by `body` are a part of this one.
///
/// Name it by what it does, such as `fetching` or `cargo build`. Outside of a
/// task the step is a task of its own, so a small application needs nothing
/// else.
///
/// [after Ctrl-C]: crate::App#ctrl-c
///
/// # Examples
///
/// ```
/// use std::io;
///
/// fn build() -> io::Result<u32> {
///     fanfare::step("compiling", || {
///         fanfare::activity("main.rs");
///         fanfare::result("1 file");
///         Ok(1)
///     })
/// }
///
/// let files = fanfare::step("building", || {
///     let files = build()?;
///     fanfare::skip("signing", "no key");
///     io::Result::Ok(files)
/// })?;
///
/// assert_eq!(files, 1);
/// # io::Result::Ok(())
/// ```
pub fn step<T, E, M>(name: impl fmt::Display, body: impl FnOnce() -> Result<T, E>) -> Result<T, E>
where
    E: AnyError<M>,
{
    Step::start(name).run(|_| body())
}

/// Run a future as a step of what is currently going on.
///
/// This is [`step()`] for a future. The step starts when this is first polled,
/// and is cancelled if it is dropped before it is done. Any async runtime will
/// do.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// async fn fetch(name: &str) -> io::Result<()> {
///     fanfare::step_async(format!("fetching {name}"), async {
///         fanfare::result("up to date");
///         Ok(())
///     })
///     .await
/// }
/// ```
pub async fn step_async<T, E, M>(
    name: impl fmt::Display,
    body: impl Future<Output = Result<T, E>>,
) -> Result<T, E>
where
    E: AnyError<M>,
{
    Step::start(name).run_async(|_| body).await
}

/// Say that a step is not run, and why.
///
/// A task where every step was skipped did nothing, and is told as such. Use
/// [`skip_task`] if it is the task itself which isn't needed.
///
/// # Examples
///
/// ```
/// let is_public = false;
///
/// if !is_public {
///     fanfare::skip("publishing", "not public");
/// }
/// ```
pub fn skip(name: impl fmt::Display, reason: impl fmt::Display) {
    Step::start(name).skip(reason);
}

/// Say that the current task is not needed, and why.
///
/// This is about the task no matter how deep in its steps it is called, and
/// replaces a reason given before. It doesn't end anything, so return as usual
/// afterwards. The task still fails if it ends with an error. In a build of a
/// [`Watch`](crate::Watch) it is about the build.
///
/// Does nothing outside of a task. See [`skip()`] for a single step.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::Parallel;
/// use fanfare::testing::{self, Outcome};
///
/// fn deploy(is_frozen: bool) -> io::Result<()> {
///     if is_frozen {
///         fanfare::skip_task("frozen until Monday");
///         return Ok(());
///     }
///
///     fanfare::step("uploading", || Ok(()))
/// }
///
/// let services = [("api", false), ("ledger", true)];
/// let deploy = |_: &_, is_frozen| deploy(is_frozen);
/// let (_, described) = testing::record(|_| Parallel::new("deploy").run(services, deploy));
///
/// assert_eq!(described.task("api").outcome(), Outcome::Ok);
/// assert_eq!(described.task("ledger").outcome(), Outcome::Skipped("frozen until Monday"));
/// ```
pub fn skip_task(reason: impl fmt::Display) {
    Scope::current().skip_task(reason);
}

/// Say what the current task or step is on right now, such as a file.
///
/// This replaces what was said before, and is not kept once it is over.
///
/// # Examples
///
/// ```
/// for name in ["Cargo.toml", "README.md"] {
///     fanfare::activity(name);
/// }
/// ```
pub fn activity(activity: impl fmt::Display) {
    Scope::current().activity(activity);
}

/// Say how many items the current task or step has done, and out of how many if
/// that is known.
///
/// See [`progress_bytes`] for an amount of data.
///
/// # Examples
///
/// ```
/// let files = ["Cargo.toml", "README.md"];
///
/// for (n, name) in files.iter().enumerate() {
///     fanfare::progress(n, files.len());
///     fanfare::activity(name);
/// }
///
/// fanfare::progress(2, None);
/// ```
pub fn progress(done: usize, total: impl Into<Option<usize>>) {
    Scope::current().progress(done, total);
}

/// Say how many bytes the current task or step has done, and out of how many if
/// that is known.
///
/// It is fine to call this for every chunk of a download.
///
/// # Examples
///
/// ```
/// let chunks = [&b"fan"[..], &b"fare"[..]];
/// let mut done = 0;
///
/// for chunk in chunks {
///     done += chunk.len() as u64;
///     fanfare::progress_bytes(done, 7);
/// }
///
/// fanfare::progress_bytes(done, None);
/// ```
pub fn progress_bytes(done: u64, total: impl Into<Option<u64>>) {
    Scope::current().progress_bytes(done, total);
}

/// Say what came out of the current task or step in a few words, such as `3
/// files changed`.
///
/// This replaces what was said before. Use [`bytes()`] for the size of something.
///
/// # Examples
///
/// ```
/// let changed = 3;
/// fanfare::result(format_args!("{changed} files changed"));
/// ```
pub fn result(result: impl fmt::Display) {
    Scope::current().result(result);
}

/// A size in text, with a unit that fits, such as `48.2 MB`.
///
/// It looks the same as in [`Scope::progress_bytes`] and [`Cell::bytes`].
///
/// [`Cell::bytes`]: crate::Cell::bytes
///
/// # Examples
///
/// ```
/// use fanfare::Scope;
///
/// fn pack(scope: &Scope, layers: usize, size: u64) {
///     scope.result(format_args!("{layers} layers, {}", fanfare::bytes(size)));
/// }
///
/// assert_eq!(fanfare::bytes(48_200_000).to_string(), "48.2 MB");
/// ```
pub fn bytes(bytes: u64) -> impl fmt::Display + fmt::Debug + Copy {
    Bytes(bytes)
}

#[derive(Clone, Copy, Debug)]
struct Bytes(u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&format_bytes(self.0))
    }
}

/// Warn about something in the current task or step, which goes on regardless.
///
/// Use [`Warning::hint`] to say what the user can do about it.
///
/// # Examples
///
/// ```
/// fanfare::warning("no license file");
/// fanfare::warning("not logged in").hint("run `cargo login` first");
/// ```
pub fn warning(warning: impl fmt::Display) -> Warning {
    Scope::current().warning(warning)
}

/// Say what the user can do about how the current task or step ends.
///
/// It is shown once that is over. Use [`Warning::hint`] for what can be done
/// about a warning, and [`Errors`] for hints about a type of error.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// fanfare::step("publishing", || {
///     fanfare::result("uploaded as a draft");
///     fanfare::hint("run `ship release` to make it public");
///     io::Result::Ok(())
/// })?;
/// # io::Result::Ok(())
/// ```
pub fn hint(hint: impl fmt::Display) {
    Scope::current().hint(hint);
}

/// A warning, see [`Scope::warning`].
///
/// The user is told once this is dropped, which is right away unless it is kept.
/// It is about the task or step it was made in, wherever that happens, and is
/// ignored if that is over by then.
///
/// # Examples
///
/// ```
/// use fanfare::Scope;
///
/// fn check(scope: &Scope) {
///     scope
///         .warning("one replica was slow to start")
///         .hint("run `ship logs web` to see why")
///         .hint("run `ship scale web` to add another");
/// }
/// ```
pub struct Warning {
    /// Where it is told, or `None` if there is nobody to tell.
    current: Option<Current>,
    warning: model::Warning,
}

impl Warning {
    fn new(current: Option<Current>, message: impl fmt::Display) -> Self {
        let warning = match &current {
            Some(..) => model::Warning::new(text(message)),
            None => model::Warning::default(),
        };

        Self { current, warning }
    }

    /// Add what the user can do about it. There can be several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn check(scope: &Scope) {
    ///     scope.warning("not logged in").hint("run `cargo login` first");
    /// }
    /// ```
    pub fn hint(mut self, hint: impl fmt::Display) -> Self {
        if self.current.is_some() {
            self.warning.hints.push(text(hint));
        }

        self
    }
}

impl Drop for Warning {
    fn drop(&mut self) {
        if let Some(current) = &self.current {
            current.feedback(Feedback::Warning(mem::take(&mut self.warning)));
        }
    }
}

impl fmt::Debug for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Warning").finish_non_exhaustive()
    }
}

/// Pass on what a program run by the current task or step printed.
///
/// It is taken as it was printed, so a line has to keep its line ending, and can
/// be passed on in several parts.
///
/// # Examples
///
/// ```
/// use std::io::{self, BufRead, BufReader};
///
/// fn pass_on(stdout: impl io::Read) -> io::Result<()> {
///     let mut stdout = BufReader::new(stdout);
///     let mut line = Vec::new();
///
///     while stdout.read_until(b'\n', &mut line)? > 0 {
///         fanfare::output(&line);
///         line.clear();
///     }
///
///     Ok(())
/// }
///
/// pass_on(&b"Compiling fanfare\nFinished\n"[..])?;
/// # io::Result::Ok(())
/// ```
pub fn output(output: impl AsRef<[u8]>) {
    Scope::current().output(output);
}

/// Make a closure part of the current task or step, wherever it is called.
///
/// A thread isn't part of anything by itself, so this wraps what it runs. The
/// same goes for the likes of `spawn_blocking`.
///
/// A `tracing` subscriber which is only set for the current thread comes along.
///
/// # Examples
///
/// ```
/// use std::{io, thread};
///
/// fanfare::step("copying", || {
///     thread::scope(|scope| {
///         scope.spawn(fanfare::inherit(|| fanfare::activity("src")));
///         scope.spawn(fanfare::inherit(|| fanfare::activity("tests")));
///     });
///
///     io::Result::Ok(())
/// })?;
/// # io::Result::Ok(())
/// ```
pub fn inherit<T>(f: impl FnOnce() -> T) -> impl FnOnce() -> T {
    inherit_in(&Scope::current(), f)
}

/// Make a closure part of `scope`, on a thread which is about to be spawned.
pub(crate) fn inherit_in<T, F>(scope: &Scope, f: F) -> impl FnOnce() -> T + use<T, F>
where
    F: FnOnce() -> T,
{
    let surroundings = Surroundings::of(scope);

    host::thread(scope, move || {
        let _entered = surroundings.enter();
        f()
    })
}

/// Make a future part of the current task or step, wherever it is polled.
///
/// This is for a future which is handed to an async runtime to be run on its
/// own. One which is awaited right here is already a part of it.
///
/// A `tracing` subscriber which is only set for the current thread comes along.
///
/// # Examples
///
/// ```
/// fn spawn(future: impl Future<Output = ()> + Send + 'static) {
///     // Hand it to a runtime.
/// }
///
/// spawn(fanfare::inherit_async(async {
///     fanfare::activity("downloading");
/// }));
/// ```
pub fn inherit_async<F>(future: F) -> impl Future<Output = F::Output>
where
    F: Future,
{
    follow(Surroundings::get(), future)
}

/// Where something is reported to, which is an application, a task or a step.
///
/// [`App`], [`Task`], [`Step`] and [`Watch`] dereference to theirs, so a function
/// which takes a `&Scope` works for any of them. It can report and start things,
/// but not end what it belongs to.
///
/// A clone is cheap and reports to the same place, so give one to a thread or a
/// future which runs by itself. Once the task or step is over, what is reported
/// is ignored.
///
/// [`App`]: crate::App
///
/// # Examples
///
/// ```
/// use std::{io, thread};
///
/// use fanfare::Scope;
///
/// fn copy(scope: &Scope) -> io::Result<()> {
///     thread::scope(|threads| {
///         for name in ["src", "tests"] {
///             threads.spawn(move || scope.step(name).ok());
///         }
///     });
///
///     scope.result("2 directories");
///     Ok(())
/// }
///
/// fn install(scope: &Scope) -> io::Result<()> {
///     scope.step("copying").run(copy)
/// }
/// ```
#[derive(Clone)]
pub struct Scope(
    /// `None` if there is nobody to tell.
    pub(crate) Option<Current>,
);

impl Scope {
    /// That of what is currently going on.
    pub(crate) fn current() -> Self {
        Self(Current::get())
    }

    /// Start a step.
    ///
    /// Outside of a task it is a task of its own, so a small application needs
    /// nothing else.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn publish(scope: &Scope, has_key: bool) {
    ///     let step = scope.step("uploading");
    ///     step.result("5 layers");
    ///     step.ok();
    ///
    ///     if !has_key {
    ///         scope.step("signing").skip("no key");
    ///     }
    /// }
    /// ```
    pub fn step(&self, name: impl fmt::Display) -> Step {
        if self.node().is_some() {
            return Step(Node::start_below(self, |id, parent| Change::StepStarted {
                id,
                parent,
                name: text(name),
            }));
        }

        let name = text(name);
        let group = Group::start_in(self.0.clone(), None, &name, Some(1));
        let mut node = group.start_task(&name);
        node.group = Some(group);
        Step(node)
    }

    /// Start a group, with how many tasks there will be if that is known.
    ///
    /// In a task or step it is a part of that, and is over once that ends.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn upgrade(scope: &Scope, repos: &[&str]) {
    ///     let group = scope.group("upgrade", repos.len());
    ///
    ///     for repo in repos {
    ///         group.task(repo).ok();
    ///     }
    /// }
    /// ```
    pub fn group(&self, name: impl fmt::Display, total: impl Into<Option<usize>>) -> Group {
        Group::start_in(self.0.clone(), self.node(), name, total.into())
    }

    /// Run the same thing for many items, each as a task of one group, which is
    /// named by what is done.
    ///
    /// The group is a part of this, wherever it is run.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// fn upgrade(scope: &Scope, repos: &[&str]) -> Result<(), fanfare::Error> {
    ///     let upgrade = scope.parallel("upgrade").at_once(8);
    ///
    ///     let outcomes = upgrade.run(repos.iter().map(|repo| (repo, repo)), |scope, repo| {
    ///         scope.activity(repo);
    ///         io::Result::Ok(())
    ///     });
    ///
    ///     outcomes.into_result().map(drop)
    /// }
    /// ```
    pub fn parallel(&self, name: impl fmt::Display) -> Parallel {
        Parallel::new_in(self, name)
    }

    /// Start a command which keeps running, named by what it does.
    ///
    /// It is always a task of its own, even in another one.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn serve(scope: &Scope) {
    ///     let watch = scope.watch("serve");
    ///     watch.build("build").ok();
    ///     watch.serving("http://127.0.0.1:8080");
    ///     watch.ok();
    /// }
    /// ```
    pub fn watch(&self, name: impl fmt::Display) -> Watch {
        Watch::start_in(self, name)
    }

    /// Say what this is on right now, such as a file.
    ///
    /// This replaces what was said before, and is not kept once it is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn format(scope: &Scope) {
    ///     for name in ["Cargo.toml", "README.md"] {
    ///         scope.activity(name);
    ///     }
    /// }
    /// ```
    pub fn activity(&self, activity: impl fmt::Display) {
        self.tell(|| Feedback::Activity(text(activity)));
    }

    /// Say how many items are done, and out of how many if that is known.
    ///
    /// See [`Scope::progress_bytes`] for an amount of data.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn format(scope: &Scope, files: &[&str]) {
    ///     for (n, name) in files.iter().enumerate() {
    ///         scope.progress(n, files.len());
    ///         scope.activity(name);
    ///     }
    /// }
    /// ```
    pub fn progress(&self, done: usize, total: impl Into<Option<usize>>) {
        self.tell(|| {
            Feedback::Progress(Progress {
                unit: Unit::Items,
                done: count(done),
                total: total.into().map(count),
            })
        });
    }

    /// Say how many bytes are done, and out of how many if that is known.
    ///
    /// It is fine to call this for every chunk of a download.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn download(scope: &Scope, chunks: &[&[u8]], total: Option<u64>) {
    ///     let mut done = 0;
    ///
    ///     for chunk in chunks {
    ///         done += chunk.len() as u64;
    ///         scope.progress_bytes(done, total);
    ///     }
    /// }
    /// ```
    pub fn progress_bytes(&self, done: u64, total: impl Into<Option<u64>>) {
        self.tell(|| {
            Feedback::Progress(Progress {
                unit: Unit::Bytes,
                done,
                total: total.into(),
            })
        });
    }

    /// Say what came out of this in a few words, such as `3 files changed`.
    ///
    /// This replaces what was said before. Use [`bytes()`] for the size of
    /// something.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn format(scope: &Scope, changed: usize) {
    ///     scope.result(format_args!("{changed} files changed"));
    /// }
    /// ```
    pub fn result(&self, result: impl fmt::Display) {
        self.tell(|| Feedback::Result(text(result)));
    }

    /// Pass on what a program printed.
    ///
    /// It is taken as it was printed, so a line has to keep its line ending, and
    /// can be passed on in several parts.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    /// use std::process::Command;
    ///
    /// use fanfare::Scope;
    ///
    /// fn build(scope: &Scope) -> io::Result<()> {
    ///     let output = Command::new("make").output()?;
    ///     scope.output(&output.stderr);
    ///     Ok(())
    /// }
    /// ```
    pub fn output(&self, output: impl AsRef<[u8]>) {
        self.tell(|| Feedback::Output(output.as_ref().to_vec()));
    }

    /// Warn about something, where the work goes on regardless.
    ///
    /// Use [`Warning::hint`] to say what the user can do about it.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn check(scope: &Scope) {
    ///     scope.warning("no license file");
    ///     scope.warning("not logged in").hint("run `cargo login` first");
    /// }
    /// ```
    pub fn warning(&self, warning: impl fmt::Display) -> Warning {
        Warning::new(self.0.clone(), warning)
    }

    /// Say what the user can do about how this ends.
    ///
    /// It is shown once that is over. Use [`Warning::hint`] for what can be done
    /// about a warning, and [`Errors`] for hints about a type of error.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn publish(scope: &Scope) {
    ///     scope.result("uploaded as a draft");
    ///     scope.hint("run `ship release` to make it public");
    /// }
    /// ```
    pub fn hint(&self, hint: impl fmt::Display) {
        self.tell(|| Feedback::Hint(text(hint)));
    }

    /// Say that the task this is in is not needed, and why.
    ///
    /// This is about the task no matter how deep in its steps it is called, and
    /// replaces a reason given before. It doesn't end anything, so return as
    /// usual afterwards. The task still fails if it ends with an error. In a
    /// build of a [`Watch`] it is about the build.
    ///
    /// Does nothing outside of a task. See [`Step::skip`] for a single step.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// fn deploy(scope: &Scope, is_frozen: bool) -> io::Result<()> {
    ///     if is_frozen {
    ///         scope.skip_task("frozen until Monday");
    ///         return Ok(());
    ///     }
    ///
    ///     scope.step("uploading").run(|_| Ok(()))
    /// }
    /// ```
    pub fn skip_task(&self, reason: impl fmt::Display) {
        if let Some(current) = &self.0
            && let Some(node) = current.node()
        {
            current.send(Change::TaskSkipped {
                node,
                reason: text(reason),
            });
        }
    }

    /// Print what the command was run for to stdout: a [`List`], a [`Table`] or a
    /// [`Diff`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, Scope};
    ///
    /// fn services(scope: &Scope) {
    ///     scope.print(List::new(["api", "web"]));
    /// }
    /// ```
    ///
    /// [`List`]: crate::List
    /// [`Table`]: crate::Table
    /// [`Diff`]: crate::Diff
    pub fn print(&self, result: impl Printable) {
        if let Some(current) = self.running() {
            current.send(Change::Printed(result.seal().0));
        }
    }

    /// Tell the user about a finding, as one in this task or step.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, Scope};
    ///
    /// fn check(scope: &Scope, manifest: &str) {
    ///     if manifest.contains("tiemout") {
    ///         scope.emit(Diagnostic::error("unknown key `tiemout`"));
    ///     }
    /// }
    /// ```
    pub fn emit(&self, diagnostic: Diagnostic) {
        if let Some(current) = self.running() {
            current.send(Change::Diagnostic {
                node: current.node(),
                diagnostic,
            });
        }
    }

    /// What is set once this is to stop, such as [by Ctrl-C].
    ///
    /// It is that of the parallel run this is in, or else that of the
    /// application. Without either it is one which nothing else sets.
    ///
    /// [by Ctrl-C]: crate::App#ctrl-c
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn deploy(scope: &Scope) {
    ///     let interrupt = scope.interrupt();
    ///
    ///     for name in ["api", "web"] {
    ///         if interrupt.is_set() {
    ///             break;
    ///         }
    ///
    ///         scope.activity(name);
    ///     }
    /// }
    /// ```
    pub fn interrupt(&self) -> Interrupt {
        let Some(current) = &self.0 else {
            return Interrupt::new();
        };

        let interrupt = current.interrupt().cloned().unwrap_or_default();
        interrupt.in_host(current.host().cloned())
    }

    /// A `tracing` span for what is logged in this task or step.
    ///
    /// An event from `tracing` or `log` is shown with the task or step whose span
    /// it happened in, the innermost one if there are several. Nothing enters the
    /// span by itself. It is not shown, unlike other spans.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    /// use tracing::Instrument;
    ///
    /// fn pull(scope: &Scope) {
    ///     let _logs = scope.span().entered();
    ///     tracing::info!(count = 12, "using cached layers");
    /// }
    ///
    /// async fn pull_async(scope: Scope) {
    ///     fetch().instrument(scope.span()).await;
    /// }
    ///
    /// async fn fetch() {
    ///     tracing::info!(count = 12, "using cached layers");
    /// }
    /// ```
    #[cfg(feature = "tracing01")]
    pub fn span(&self) -> tracing::Span {
        self.0.as_ref().map_or_else(tracing::Span::none, log::span)
    }

    /// Make this the current one while `f` runs.
    pub(crate) fn enter<T>(&self, f: impl FnOnce() -> T) -> T {
        let _entered = self.0.clone().map(Current::enter);
        f()
    }

    /// Make this the current one whenever `future` is polled.
    pub(crate) async fn follow<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        let surroundings = Surroundings {
            current: self.0.clone(),
            logs: Logs::default(),
        };

        follow(surroundings, future).await
    }

    fn node(&self) -> Option<NodeId> {
        self.0.as_ref().and_then(Current::node)
    }

    /// Who to tell, unless the task or step is over. This is for changes which
    /// are not ignored for that by the one who is told.
    fn running(&self) -> Option<&Current> {
        self.0.as_ref().filter(|current| !current.is_over())
    }

    fn tell(&self, feedback: impl FnOnce() -> Feedback) {
        if let Some(current) = &self.0 {
            current.feedback(feedback());
        }
    }
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope").finish_non_exhaustive()
    }
}

/// Tasks which belong together, such as a command and everything it is run for.
///
/// This is for applications which start and end tasks by hand, such as with a
/// scheduler of their own. Use [`Scope::parallel`] for any other. The group is over
/// once this is dropped, which cancels the tasks still running in it.
///
/// One which is started from the scope of a task or step is a part of that, and is
/// over once that ends.
///
/// # Examples
///
/// ```
/// use std::collections::HashMap;
///
/// use fanfare::Scope;
///
/// enum Event {
///     Started(u32, &'static str),
///     Printed(u32, &'static str),
///     Exited(u32, i32),
/// }
///
/// fn run(scope: &Scope, events: impl IntoIterator<Item = Event>) {
///     let group = scope.group("ci", None);
///     let mut tasks = HashMap::new();
///
///     for event in events {
///         match event {
///             Event::Started(id, name) => {
///                 tasks.insert(id, group.task(name));
///             }
///             Event::Printed(id, line) => {
///                 if let Some(task) = tasks.get(&id) {
///                     task.output(line);
///                 }
///             }
///             Event::Exited(id, code) => {
///                 if let Some(task) = tasks.remove(&id) {
///                     task.result(format_args!("exit code {code}"));
///
///                     if code == 0 {
///                         task.ok();
///                     } else {
///                         task.fail();
///                     }
///                 }
///             }
///         }
///     }
/// }
/// ```
#[must_use = "the group is over once this is dropped"]
pub struct Group {
    id: GroupId,
    /// Where it is told about, or `None` if there is nobody to tell.
    current: Option<Current>,
}

impl Group {
    /// Start a group, with how many tasks there will be if that is known.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Group;
    ///
    /// let repos = ["kick", "trug"];
    /// let group = Group::start("upgrade", repos.len());
    ///
    /// for repo in repos {
    ///     group.task(repo).ok();
    /// }
    ///
    /// let group = Group::start("watch", None);
    /// ```
    pub fn start(name: impl fmt::Display, total: impl Into<Option<usize>>) -> Self {
        Scope::current().group(name, total)
    }

    /// Start a group which is a part of `parent`, if there is one.
    pub(crate) fn start_in(
        current: Option<Current>,
        parent: Option<NodeId>,
        name: impl fmt::Display,
        total: Option<usize>,
    ) -> Self {
        let id = GroupId::next();

        if let Some(current) = &current {
            current.send(Change::GroupStarted {
                id,
                parent,
                name: text(name),
                total: total.map(count),
            });
        }

        Self { id, current }
    }

    /// Say how many tasks there will be, once that is known or if it changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn upgrade(scope: &Scope, repos: impl Iterator<Item = String>) {
    ///     let group = scope.group("upgrade", None);
    ///     let repos = repos.collect::<Vec<_>>();
    ///     group.total(repos.len());
    /// }
    /// ```
    pub fn total(&self, total: usize) {
        if let Some(current) = &self.current {
            current.send(Change::GroupTotal {
                id: self.id,
                total: count(total),
            });
        }
    }

    /// Start a task.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use std::{fs, io};
    ///
    /// use fanfare::Scope;
    ///
    /// fn clean(scope: &Scope, paths: &[&Path]) -> io::Result<()> {
    ///     let group = scope.group("clean", paths.len());
    ///
    ///     for path in paths {
    ///         let task = group.task(path.display());
    ///
    ///         if !path.exists() {
    ///             task.skip("not there");
    ///             continue;
    ///         }
    ///
    ///         task.run(|_| fs::remove_dir_all(path))?;
    ///     }
    ///
    ///     Ok(())
    /// }
    /// ```
    pub fn task(&self, name: impl fmt::Display) -> Task {
        Task(self.start_task(name))
    }

    fn start_task(&self, name: impl fmt::Display) -> Node {
        self.start_node(|id, group| Change::TaskStarted {
            id,
            group,
            name: text(name),
        })
    }

    /// Start what `change` says, which is a task of this.
    pub(crate) fn start_node(&self, change: impl FnOnce(NodeId, GroupId) -> Change) -> Node {
        Node::new(Scope(self.current.as_ref().map(|current| {
            let id = NodeId::next();
            current.send(change(id, self.id));
            current.with_node(id)
        })))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(current) = &self.current {
            current.send(Change::GroupEnded { id: self.id });
        }
    }
}

impl fmt::Debug for Group {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Group").finish_non_exhaustive()
    }
}

/// A task which is started and ended by hand, see [`Group::task`].
///
/// It is cancelled if it is dropped before it was ended with [`ok`], [`fail`],
/// [`fail_with`], [`skip`], [`end`] or [`run`]. So are the steps still running in
/// it once it ends.
///
/// What is said about it goes through its [`Scope`], which this dereferences to.
///
/// # Examples
///
/// ```
/// use fanfare::{Scope, Task};
///
/// fn deploy(task: Task) {
///     let step = task.step("uploading");
///     step.progress_bytes(512, 1024);
///     step.ok();
///
///     task.result("2 services restarted");
///     task.ok();
/// }
///
/// fn deploy_all(scope: &Scope) {
///     let group = scope.group("deploy", 1);
///     deploy(group.task("moore"));
/// }
/// ```
///
/// [`ok`]: Task::ok
/// [`fail`]: Task::fail
/// [`fail_with`]: Task::fail_with
/// [`skip`]: Task::skip
/// [`end`]: Task::end
/// [`run`]: Task::run
#[must_use = "the task is cancelled if this is dropped"]
pub struct Task(pub(crate) Node);

/// A step, see [`Scope::step`].
///
/// Use [`run`] for what can fail, as it ends this with the error. Returning early
/// with a `?` otherwise drops this, which is then shown as cancelled. Ending it by
/// hand is for what can't fail, or doesn't begin and end with a piece of code, such
/// as the steps of another program which tells about them.
///
/// It is cancelled if it is dropped before it was ended with [`ok`], [`fail`],
/// [`fail_with`], [`skip`], [`end`] or [`run`]. So are the steps still running in
/// it once it ends.
///
/// What is said about it goes through its [`Scope`], which this dereferences to.
///
/// # Examples
///
/// ```
/// use std::collections::HashMap;
/// use std::time::Duration;
///
/// use fanfare::Scope;
///
/// /// Takes messages such as `start unit` and `ok unit 120`.
/// fn follow<'a>(scope: &Scope, messages: impl IntoIterator<Item = &'a str>) {
///     let mut steps = HashMap::new();
///
///     for message in messages {
///         let mut words = message.split(' ');
///         let (Some(kind), Some(name)) = (words.next(), words.next()) else {
///             continue;
///         };
///
///         if kind == "start" {
///             steps.insert(name, scope.step(name));
///             continue;
///         }
///
///         let millis = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
///
///         if let Some(step) = steps.remove(name) {
///             let step = step.took(Duration::from_millis(millis));
///
///             if kind == "ok" {
///                 step.ok();
///             } else {
///                 step.fail();
///             }
///         }
///     }
/// }
/// ```
///
/// [`ok`]: Step::ok
/// [`fail`]: Step::fail
/// [`fail_with`]: Step::fail_with
/// [`skip`]: Step::skip
/// [`end`]: Step::end
/// [`run`]: Step::run
#[must_use = "the step is cancelled if this is dropped"]
pub struct Step(pub(crate) Node);

impl Step {
    /// Start a step of what is currently going on.
    ///
    /// Outside of a task it is a task of its own, as with [`step()`].
    ///
    /// This doesn't make it the current one. See [`Step::run`] for that.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Step;
    ///
    /// let step = Step::start("uploading");
    /// step.ok();
    /// ```
    pub fn start(name: impl fmt::Display) -> Self {
        Scope::current().step(name)
    }
}

/// How tasks and steps end, which is the same for both. `$var` is what one is
/// called in the examples.
macro_rules! handle {
    ($ty:ident, $var:literal) => {
        impl $ty {
            /// Run `body` as all that is left of this.
            ///
            /// Returns what `body` does. This fails if that is an error, and is
            /// cancelled if `body` panics or if the error comes [after
            /// Ctrl-C](crate::App#ctrl-c).
            ///
            /// # Examples
            ///
            /// ```
            /// use std::{fs, io};
            ///
            #[doc = concat!("use fanfare::{Scope, ", stringify!($ty), "};")]
            ///
            /// fn read(scope: &Scope) -> io::Result<String> {
            ///     scope.activity("ship.toml");
            ///     fs::read_to_string("ship.toml")
            /// }
            ///
            #[doc = concat!("fn run(", $var, ": ", stringify!($ty), ") -> io::Result<String> {")]
            #[doc = concat!("    ", $var, ".run(read)")]
            /// }
            /// ```
            pub fn run<T, E, M>(self, body: impl FnOnce(&Scope) -> Result<T, E>) -> Result<T, E>
            where
                E: AnyError<M>,
            {
                let result = self.enter(|| body(&self));
                self.end(result)
            }

            /// Run the future `body` returns as all that is left of this.
            ///
            /// Returns what the future does. This fails if that is an error, and
            /// is cancelled if the future is dropped before it is done or if the
            /// error comes [after Ctrl-C](crate::App#ctrl-c).
            ///
            /// # Examples
            ///
            /// ```
            /// use std::io;
            ///
            #[doc = concat!("use fanfare::{Scope, ", stringify!($ty), "};")]
            ///
            /// async fn fetch(scope: Scope) -> io::Result<()> {
            ///     scope.result("up to date");
            ///     Ok(())
            /// }
            ///
            #[doc = concat!("async fn run(", $var, ": ", stringify!($ty), ") -> io::Result<()> {")]
            #[doc = concat!("    ", $var, ".run_async(fetch).await")]
            /// }
            /// ```
            pub async fn run_async<T, E, M, F>(self, body: impl FnOnce(Scope) -> F) -> Result<T, E>
            where
                F: Future<Output = Result<T, E>>,
                E: AnyError<M>,
            {
                let scope = Scope::clone(&self);
                let future = self.enter(|| body(scope));
                let result = self.follow(future).await;
                self.end(result)
            }

            /// End this by how something went, and return that.
            ///
            /// It went well if `result` is `Ok`, and otherwise this does what
            /// [`fail_with`](Self::fail_with) does.
            ///
            /// # Examples
            ///
            /// ```
            /// use std::{fs, io};
            ///
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn read(", $var, ": ", stringify!($ty), ") -> io::Result<String> {")]
            ///     let settings = fs::read_to_string("ship.toml");
            #[doc = concat!("    ", $var, ".end(settings)")]
            /// }
            /// ```
            pub fn end<T, E, M>(self, result: Result<T, E>) -> Result<T, E>
            where
                E: AnyError<M>,
            {
                self.0.end_with(&result);
                result
            }

            /// Say how long this took, if that is known better than from when it
            /// was started and ended here.
            ///
            /// # Examples
            ///
            /// ```
            /// use std::time::Duration;
            ///
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn end(", $var, ": ", stringify!($ty), ") {")]
            #[doc = concat!("    ", $var, ".took(Duration::from_millis(1500)).ok();")]
            /// }
            /// ```
            pub fn took(mut self, took: Duration) -> Self {
                self.0.took = Some(took);
                self
            }

            /// End this, which went well.
            ///
            /// # Examples
            ///
            /// ```
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn end(", $var, ": ", stringify!($ty), ") {")]
            #[doc = concat!("    ", $var, ".ok();")]
            /// }
            /// ```
            pub fn ok(self) {
                self.0.end(Outcome::Ok);
            }

            /// End this, which failed for a reason the user was already told,
            /// such as by the output of a program.
            ///
            /// It failed even if this is called after Ctrl-C. Drop it instead if
            /// it was cancelled.
            ///
            /// # Examples
            ///
            /// ```
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn end(", $var, ": ", stringify!($ty), ") {")]
            #[doc = concat!("    ", $var, ".result(\"exit code 1\");")]
            #[doc = concat!("    ", $var, ".fail();")]
            /// }
            /// ```
            pub fn fail(self) {
                self.0.end(Outcome::Failed(None));
            }

            /// End this, which failed because of `error`, or was cancelled if this
            /// is called [after Ctrl-C](crate::App#ctrl-c).
            ///
            /// # Examples
            ///
            /// ```
            /// use std::fs;
            ///
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn end(", $var, ": ", stringify!($ty), ") {")]
            ///     match fs::remove_dir_all("dist") {
            #[doc = concat!("        Ok(()) => ", $var, ".ok(),")]
            #[doc = concat!("        Err(error) => ", $var, ".fail_with(&error),")]
            ///     }
            /// }
            /// ```
            pub fn fail_with<M>(self, error: &impl AnyError<M>) {
                self.0.fail_with(error);
            }

            /// End this without having done anything, and say why.
            ///
            /// # Examples
            ///
            /// ```
            #[doc = concat!("use fanfare::", stringify!($ty), ";")]
            ///
            #[doc = concat!("fn end(", $var, ": ", stringify!($ty), ") {")]
            #[doc = concat!("    ", $var, ".skip(\"already up to date\");")]
            /// }
            /// ```
            pub fn skip(self, reason: impl fmt::Display) {
                let reason = text(reason);
                self.0.end(Outcome::Skipped { reason });
            }
        }

        impl Deref for $ty {
            type Target = Scope;

            fn deref(&self) -> &Scope {
                &self.0.scope
            }
        }

        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($ty)).finish_non_exhaustive()
            }
        }
    };
}

handle!(Task, "task");
handle!(Step, "step");

/// A task or step, which is cancelled when dropped unless it was ended.
pub(crate) struct Node {
    /// Has nobody to tell once this is over.
    pub(crate) scope: Scope,
    took: Option<Duration>,
    /// The group of a task which is the only one in it. It ends after the task,
    /// since fields are dropped last.
    pub(crate) group: Option<Group>,
}

impl Node {
    fn new(scope: Scope) -> Self {
        Self {
            scope,
            took: None,
            group: None,
        }
    }

    /// Start what `change` says, which is a step of `parent`.
    pub(crate) fn start_below(
        parent: &Scope,
        change: impl FnOnce(NodeId, NodeId) -> Change,
    ) -> Self {
        Self::new(Scope(parent.0.as_ref().and_then(|current| {
            let parent = current.node()?;
            let id = NodeId::next();
            current.send(change(id, parent));
            Some(current.with_node(id))
        })))
    }

    /// One which is ignored, since `scope` is over.
    pub(crate) fn ignored(scope: &Scope) -> Self {
        Self::new(scope.clone())
    }

    pub(crate) fn end(mut self, outcome: Outcome) {
        self.finish(outcome);
    }

    pub(crate) fn end_with<T, E, M>(self, result: &Result<T, E>)
    where
        E: AnyError<M>,
    {
        match result {
            Ok(..) => self.end(Outcome::Ok),
            Err(error) => self.fail_with(error),
        }
    }

    pub(crate) fn fail_with<M>(self, error: &impl AnyError<M>) {
        self.fail_or_cancel(error);
    }

    /// End this because of `error`, which most likely came from an interrupt if
    /// there was one. A terminal interrupts the programs which are run as well,
    /// and other work can only stop early by returning an error.
    ///
    /// Returns whether this was cancelled, and didn't fail.
    pub(crate) fn fail_or_cancel<M>(self, error: &impl AnyError<M>) -> bool {
        let Some(current) = &self.scope.0 else {
            return false;
        };

        let is_interrupted =
            current.interrupt().is_some_and(Interrupt::is_set) || was_interrupted(error.as_error());

        let report = match current.errors() {
            Some(errors) => errors.report(error),
            None => Errors::new().report(error),
        };

        // NB: What failed before the interrupt can still be on its way out.
        if is_interrupted && !has_failed_tasks(error) && !current.is_told(report.failure()) {
            current.feedback(Feedback::Interrupted(report.into_failure()));
            self.end(Outcome::Cancelled);
            return true;
        }

        let (feedback, outcome) = report.into_outcome();

        for feedback in feedback {
            current.feedback(feedback);
        }

        self.end(outcome);
        false
    }

    fn finish(&mut self, outcome: Outcome) {
        let Some(current) = self.scope.0.take() else {
            return;
        };

        if let Some(id) = current.node() {
            current.send(Change::Ended {
                id,
                outcome,
                took: self.took,
            });
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.finish(Outcome::Cancelled);
    }
}

/// What code is run in, to be entered wherever it ends up running. What there is
/// none of is left as it is there.
struct Surroundings {
    current: Option<Current>,
    logs: Logs,
}

impl Surroundings {
    fn get() -> Self {
        Self::of(&Scope::current())
    }

    fn of(scope: &Scope) -> Self {
        Self {
            current: scope.0.clone(),
            logs: Logs::current(),
        }
    }

    fn enter(&self) -> (Option<Entered>, log::Entered) {
        (self.current.clone().map(Current::enter), self.logs.enter())
    }
}

/// Run a future with `surroundings` entered whenever it is polled, and when it
/// is dropped.
async fn follow<F>(surroundings: Surroundings, future: F) -> F::Output
where
    F: Future,
{
    let mut follow = Follow {
        surroundings,
        future: pin!(Some(future)),
    };

    future::poll_fn(move |cx| follow.poll(cx)).await
}

struct Follow<'a, F> {
    surroundings: Surroundings,
    /// Only `None` while this is dropped.
    future: Pin<&'a mut Option<F>>,
}

impl<F> Follow<'_, F>
where
    F: Future,
{
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _entered = self.surroundings.enter();

        match self.future.as_mut().as_pin_mut() {
            Some(future) => future.poll(cx),
            None => Poll::Pending,
        }
    }
}

impl<F> Drop for Follow<'_, F> {
    fn drop(&mut self) {
        let _entered = self.surroundings.enter();
        self.future.set(None);
    }
}

fn has_failed_tasks<M>(error: &impl AnyError<M>) -> bool {
    iter::successors(Some(error.as_error()), |error| error.source())
        .filter_map(|error| error.downcast_ref::<Error>())
        .any(Error::is_tasks_failed)
}

fn count(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// Whether something ended with this error because it was told to stop.
fn was_interrupted(error: &(dyn error::Error + 'static)) -> bool {
    iter::successors(Some(error), |error| error.source())
        .filter_map(|error| error.downcast_ref::<Error>())
        .any(Error::is_interrupted)
}

/// Unlike `to_string` and `format!`, this doesn't panic if `value` fails to be
/// displayed.
pub(crate) fn text(value: impl fmt::Display) -> String {
    let mut text = String::new();
    _ = write!(text, "{value}");
    text
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Arc, Mutex};
    use std::task::Waker;
    use std::thread;

    use super::*;
    use crate::model::Sink;
    use crate::model::record::{Described, Record};
    use crate::output::{Diff, List, Printed, Table};

    #[derive(Default)]
    struct TestSink {
        record: Mutex<Record>,
        errors: Option<Errors>,
    }

    impl Sink for TestSink {
        fn send(&self, change: Change) {
            self.record.lock().unwrap().apply(change, Duration::ZERO);
        }

        fn errors(&self) -> Option<&Errors> {
            self.errors.as_ref()
        }

        fn is_running(&self, node: NodeId) -> bool {
            self.record.lock().unwrap().is_running(node)
        }
    }

    fn describe_with(errors: Option<Errors>, f: impl FnOnce()) -> Described {
        let sink = Arc::new(TestSink {
            errors,
            ..TestSink::default()
        });

        {
            let _entered = Current::new(sink.clone(), None).enter();
            f();
        }

        let record = std::mem::take(&mut *sink.record.lock().unwrap());
        record.finish(Duration::ZERO)
    }

    fn describe(f: impl FnOnce()) -> Described {
        describe_with(None, f)
    }

    /// The tasks and steps, as `task/step`, and how each ended.
    fn outcomes(described: &Described) -> Vec<(String, Outcome)> {
        let nodes = described.nodes.iter().map(|n| {
            let mut path = vec![n.node.task.clone()];
            path.extend(n.node.path.iter().cloned());
            (path.join("/"), n.outcome.clone())
        });

        nodes.collect()
    }

    fn ended<const N: usize>(expected: [(&str, Outcome); N]) -> Vec<(String, Outcome)> {
        expected.map(|(path, o)| (path.to_owned(), o)).to_vec()
    }

    fn skipped(reason: &str) -> Outcome {
        Outcome::Skipped {
            reason: reason.to_owned(),
        }
    }

    fn failed(outcome: &Outcome) -> &crate::model::Failure {
        match outcome {
            Outcome::Failed(Some(failure)) => failure,
            outcome => panic!("expected a failure: {outcome:?}"),
        }
    }

    fn poll<F>(future: Pin<&mut F>) -> Poll<F::Output>
    where
        F: Future,
    {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    /// Is pending the first time it is polled.
    async fn pause() {
        let mut paused = false;

        future::poll_fn(move |_| {
            if std::mem::replace(&mut paused, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    #[test]
    fn sizes_in_text() {
        assert_eq!(bytes(999).to_string(), "999 B");
        assert_eq!(bytes(48_200_000).to_string(), "48.2 MB");
        assert_eq!(format!("{:>8}", bytes(48_200_000)), " 48.2 MB");

        let described = describe(|| {
            _ = step("packing", || {
                result(bytes(48_200_000));
                io::Result::Ok(())
            });
        });

        let packing = &described.nodes[0].node;
        assert_eq!(packing.result.as_deref(), Some("48.2 MB"));
    }

    #[test]
    fn nobody_to_tell() {
        let value = step("step", || {
            activity("activity");
            progress(1, 2);
            progress_bytes(1, None);
            result("result");
            warning("warning").hint("hint");
            hint("hint");
            output("output");
            skip("skipped", "reason");
            skip_task("reason");
            io::Result::Ok(1)
        });

        assert_eq!(value.unwrap(), 1);
        assert!(step("step", || Err::<(), _>(io::Error::other("no"))).is_err());

        let group = Group::start("group", None);
        group.total(1);
        let task = group.task("task");
        task.step("step").ok();
        assert_eq!(task.enter(|| 1), 1);
        task.fail_with(&io::Error::other("no"));
    }

    #[test]
    fn steps_nest() {
        let described = describe(|| {
            let group = Group::start("upgrade", 1);

            let value = group.task("kick").run(|_| {
                step("outer", || {
                    step("inner", || io::Result::Ok(()))?;
                    skip("skipped", "not needed");
                    io::Result::Ok(1)
                })
            });

            assert_eq!(value.unwrap(), 1);
        });

        let expected = ended([
            ("kick", Outcome::Ok),
            ("kick/outer", Outcome::Ok),
            ("kick/outer/inner", Outcome::Ok),
            ("kick/outer/skipped", skipped("not needed")),
        ]);

        assert_eq!(outcomes(&described), expected);
        assert_eq!(described.groups.len(), 1);
        assert_eq!(described.groups[0].group.name, "upgrade");
        assert_eq!(described.groups[0].group.total, Some(1));
    }

    #[test]
    fn feedback_is_about_the_innermost() {
        let described = describe(|| {
            let outer = Step::start("outer");

            outer.enter(|| {
                _ = step("inner", || {
                    activity("inner");
                    progress(1, 2);
                    result(3);
                    warning("careful").hint("slow down").hint("look");
                    hint("do this");
                    output("one");
                    output(b"two");
                    io::Result::Ok(())
                });

                activity("outer");
                progress_bytes(5, None);
            });

            outer.ok();
        });

        let [outer, inner] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(outer.node.activity.as_deref(), Some("outer"));
        let p = outer.node.progress.unwrap();
        assert_eq!((p.unit, p.done, p.total), (Unit::Bytes, 5, None));

        let inner = &inner.node;
        assert_eq!(inner.activity.as_deref(), Some("inner"));
        let p = inner.progress.unwrap();
        assert_eq!((p.unit, p.done, p.total), (Unit::Items, 1, Some(2)));
        assert_eq!(inner.result.as_deref(), Some("3"));
        assert_eq!(inner.warnings.len(), 1);
        assert_eq!(inner.warnings[0].message, "careful");
        assert_eq!(inner.warnings[0].hints, ["slow down", "look"]);
        assert_eq!(inner.hints, ["do this"]);
        assert_eq!(inner.output, b"onetwo");
    }

    #[test]
    fn outside_of_a_task() {
        let described = describe(|| {
            warning("outside");
            step("building", || step("compiling", || io::Result::Ok(()))).unwrap();
            skip("signing", "no key");
        });

        let expected = ended([
            ("building", Outcome::Ok),
            ("building/compiling", Outcome::Ok),
            ("signing", skipped("no key")),
        ]);

        assert_eq!(outcomes(&described), expected);
        let warning = Feedback::Warning(model::Warning::new("outside"));
        assert_eq!(described.outside, [warning]);

        let groups = described.groups.iter();
        let groups = groups.map(|g| (g.group.name.as_str(), g.group.total, g.group.tasks.ended()));
        let expected = [("building", Some(1), 1), ("signing", Some(1), 1)];
        assert_eq!(groups.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn the_task_is_skipped_from_a_step() {
        let described = describe(|| {
            skip_task("nobody hears this");

            let group = Group::start("deploy", 2);

            let result = group.task("api").run(|_| {
                step("checking", || {
                    skip_task("already deployed");
                    io::Result::Ok(())
                })
            });

            result.unwrap();

            let result = group.task("web").run(|_| {
                skip_task("not needed");
                Err::<(), _>(io::Error::other("no"))
            });

            result.unwrap_err();

            step("alone", || {
                skip_task("not needed");
                io::Result::Ok(())
            })
            .unwrap();
        });

        let [api, checking, web, alone] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(api.outcome, skipped("already deployed"));
        assert_eq!(checking.outcome, Outcome::Ok);
        assert_eq!(failed(&web.outcome).message, "no");
        assert_eq!(alone.outcome, skipped("not needed"));
        assert_eq!(described.outside, []);
    }

    #[test]
    fn errors_fail_the_step() {
        let described = describe(|| {
            let error = step("reading", || {
                Err::<(), _>(anyhow::anyhow!("not found").context("Reading config"))
            });

            assert_eq!(error.unwrap_err().to_string(), "Reading config");
        });

        let failure = failed(&described.nodes[0].outcome);
        assert_eq!(failure.message, "Reading config");
        assert_eq!(failure.causes, ["not found"]);
    }

    #[test]
    fn the_application_knows_its_errors() {
        let errors = Errors::new()
            .on(|_: &io::Error, report| report.hint("check the disk"))
            .on(|_: &fmt::Error, report| {
                report.hint("look above");
                report.already_shown();
            });

        let described = describe_with(Some(errors), || {
            _ = step("one", || Err::<(), _>(io::Error::other("not found")));
            Step::start("two").fail_with(&fmt::Error);
            Step::start("three").fail();
        });

        let [one, two, three] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(failed(&one.outcome).hints, ["check the disk"]);
        assert_eq!(two.outcome, Outcome::Failed(None));
        assert_eq!(two.node.hints, ["look above"]);
        assert_eq!(three.outcome, Outcome::Failed(None));
    }

    #[test]
    fn dropping_cancels() {
        let described = describe(|| {
            let group = Group::start("group", None);
            group.total(3);
            let task = group.task("dropped");
            let _inside = task.step("inside");
            drop(task);
            let _running = group.task("running");
            drop(group);
            drop(Step::start("step"));
        });

        let expected = ended([
            ("dropped", Outcome::Cancelled),
            ("dropped/inside", Outcome::Cancelled),
            ("running", Outcome::Cancelled),
            ("step", Outcome::Cancelled),
        ]);

        assert_eq!(outcomes(&described), expected);
        assert_eq!(described.groups[0].group.total, Some(3));
    }

    #[test]
    fn panics_cancel() {
        let described = describe(|| {
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                step("outer", || {
                    step("inner", || -> io::Result<()> { panic!("on purpose") })
                })
            }));

            assert!(panicked.is_err());
            assert_eq!(Current::get().unwrap().node(), None);
        });

        let expected = ended([
            ("outer", Outcome::Cancelled),
            ("outer/inner", Outcome::Cancelled),
        ]);

        assert_eq!(outcomes(&described), expected);
    }

    #[test]
    fn handles_say_how_long_it_took() {
        let took = Duration::from_secs(3);

        let described = describe(|| {
            Step::start("told").took(took).ok();
            Step::start("not told").ok();
        });

        assert_eq!(described.nodes[0].took, took);
        assert_eq!(described.nodes[1].took, Duration::ZERO);
    }

    #[test]
    fn futures_at_the_same_time() {
        async fn work(name: &str) -> io::Result<()> {
            step_async(name, async {
                pause().await;
                step("inside", || io::Result::Ok(()))?;
                result(name);
                Ok(())
            })
            .await
        }

        let described = describe(|| {
            let group = Group::start("group", 2);
            let mut one = pin!(group.task("one").run_async(|_| work("a")));
            let mut two = pin!(group.task("two").run_async(|_| work("b")));

            assert!(poll(one.as_mut()).is_pending());
            assert!(poll(two.as_mut()).is_pending());
            assert_eq!(Current::get().unwrap().node(), None);
            assert!(poll(one).is_ready());
            assert!(poll(two).is_ready());
        });

        let expected = ended([
            ("one", Outcome::Ok),
            ("two", Outcome::Ok),
            ("one/a", Outcome::Ok),
            ("two/b", Outcome::Ok),
            ("one/a/inside", Outcome::Ok),
            ("two/b/inside", Outcome::Ok),
        ]);

        let mut outcomes = outcomes(&described);
        outcomes.sort_by_key(|(path, _)| path.matches('/').count());
        assert_eq!(outcomes, expected);

        let results = described.nodes.iter();
        let results = results.filter_map(|n| n.node.result.as_deref());
        assert_eq!(results.collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn dropped_futures_are_cancelled_in_place() {
        struct Warn;

        impl Drop for Warn {
            fn drop(&mut self) {
                warning("left behind");
            }
        }

        let described = describe(|| {
            drop(step_async("never polled", async { io::Result::Ok(()) }));

            let mut future = Box::pin(step_async("polled", async {
                let _warn = Warn;
                pause().await;
                io::Result::Ok(())
            }));

            assert!(poll(future.as_mut()).is_pending());
        });

        let expected = ended([("polled", Outcome::Cancelled)]);
        assert_eq!(outcomes(&described), expected);
        let expected = [model::Warning::new("left behind")];
        assert_eq!(described.nodes[0].node.warnings, expected);
    }

    #[test]
    fn warnings_are_about_where_they_were_made() {
        let described = describe(|| {
            let outer = Step::start("outer");
            let inner = outer.step("inner");
            let late = inner.enter(|| warning("from inner"));
            let by_handle = inner.warning("by handle");

            outer.enter(|| {
                drop(late);
                drop(by_handle.hint("look"));
            });

            let too_late = inner.warning("too late");
            inner.ok();
            drop(too_late);
            outer.ok();
        });

        let [outer, inner] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(outer.node.warnings, []);
        let messages = inner.node.warnings.iter().map(|w| w.message.as_str());
        assert_eq!(messages.collect::<Vec<_>>(), ["from inner", "by handle"]);
        assert_eq!(inner.node.warnings[1].hints, ["look"]);
        assert_eq!(described.outside, []);
    }

    #[test]
    fn other_threads() {
        let described = describe(|| {
            let outer = Step::start("outer");

            let (inherited, future) = outer.enter(|| {
                let inherited = inherit(|| step("closure", || io::Result::Ok(())));
                let future = step_async("future", async { io::Result::Ok(()) });
                (inherited, inherit_async(future))
            });

            let thread = thread::spawn(move || {
                warning("nobody hears this");
                inherited().unwrap();
                assert!(poll(Box::pin(future).as_mut()).is_ready());
            });

            thread.join().unwrap();
            outer.ok();
        });

        let expected = ended([
            ("outer", Outcome::Ok),
            ("outer/closure", Outcome::Ok),
            ("outer/future", Outcome::Ok),
        ]);

        assert_eq!(outcomes(&described), expected);
        assert_eq!(described.outside, []);
    }

    /// Report everything there is to a scope.
    fn report(scope: &Scope) {
        scope.step("step").ok();
        scope.group("group", 1).task("task").ok();

        let watch = scope.watch("watch");
        watch.serving("here");
        watch.build("build").ok();
        watch.ok();

        scope.activity("activity");
        scope.progress(1, 2);
        scope.progress_bytes(1, None);
        scope.result("result");
        scope.output("output");
        scope.warning("warning").hint("hint");
        scope.hint("hint");
        scope.skip_task("not needed");
        scope.print(List::new(["list"]));
        scope.print(Table::new().column("table"));
        scope.print(Diff::created("diff", "text"));
        scope.emit(Diagnostic::error("diagnostic"));
    }

    fn printed() -> [Printed; 3] {
        [
            Printed::List(List::new(["list"])),
            Printed::Table(Table::new().column("table")),
            Printed::Diff(Diff::created("diff", "text")),
        ]
    }

    #[test]
    fn tasks_steps_and_watches_are_scopes() {
        let described = describe(|| {
            let group = Group::start("group", 1);
            let task = group.task("a");
            report(&task);
            task.ok();

            let step = Step::start("b");
            report(&step);
            step.ok();

            let watch = Watch::start("c");
            report(&watch);
            watch.ok();
        });

        assert_eq!(described.outside, []);
        assert_eq!(
            described.printed,
            [printed(), printed(), printed()].concat()
        );
        assert_eq!(described.diagnostics.len(), 3);

        for name in ["a", "b", "c"] {
            let mut nodes = described.nodes.iter();
            let ended = nodes.find(|n| n.node.task == name).unwrap();
            assert_eq!(ended.outcome, skipped("not needed"));

            let node = &ended.node;
            let found = Diagnostic::error("diagnostic");
            assert!(described.diagnostics.contains(&(Some(node.id), found)));
            assert_eq!(node.activity.as_deref(), Some("activity"));
            assert_eq!(node.progress.unwrap().unit, Unit::Bytes);
            assert_eq!(node.result.as_deref(), Some("result"));
            assert_eq!(node.output, b"output");
            assert_eq!(node.warnings[0].hints, ["hint"]);
            assert_eq!(node.hints, ["hint"]);

            let outcomes = outcomes(&described);

            for inside in ["step", "task"] {
                let expected = (format!("{name}/{inside}"), Outcome::Ok);
                assert!(outcomes.contains(&expected), "{outcomes:?}");
            }
        }

        let watches = described.nodes.iter().filter(|n| n.node.task == "watch");
        assert_eq!(watches.filter(|n| n.node.path.is_empty()).count(), 3);
    }

    #[test]
    fn bodies_are_given_their_scope() {
        let described = describe(|| {
            let group = Group::start("group", 1);

            let value = group.task("task").run(|task| {
                // What is current and what is given are the same.
                activity("from within");

                task.step("step").run(|step| {
                    task.result("of the task");
                    step.result("of the step");
                    io::Result::Ok(1)
                })
            });

            assert_eq!(value.unwrap(), 1);

            let future = Step::start("future").run_async(|scope| async move {
                pause().await;
                scope.result("of the future");
                scope.step("inside").ok();
                io::Result::Ok(())
            });

            let mut future = pin!(future);
            assert!(poll(future.as_mut()).is_pending());
            assert!(poll(future).is_ready());
        });

        let expected = ended([
            ("task", Outcome::Ok),
            ("task/step", Outcome::Ok),
            ("future", Outcome::Ok),
            ("future/inside", Outcome::Ok),
        ]);

        assert_eq!(outcomes(&described), expected);
        assert_eq!(
            described.nodes[0].node.activity.as_deref(),
            Some("from within")
        );

        let results = described.nodes.iter();
        let results = results.filter_map(|n| n.node.result.as_deref());
        let expected = ["of the task", "of the step", "of the future"];
        assert_eq!(results.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn ending_by_a_result() {
        let described = describe(|| {
            let value = Step::start("ok").end(io::Result::Ok(1));
            assert_eq!(value.unwrap(), 1);

            let error = Step::start("failed").end(Err::<(), _>(io::Error::other("no")));
            assert_eq!(error.unwrap_err().to_string(), "no");
        });

        assert_eq!(described.nodes[0].outcome, Outcome::Ok);
        assert_eq!(failed(&described.nodes[1].outcome).message, "no");
    }

    #[test]
    fn scopes_which_are_over_are_ignored() {
        let described = describe(|| {
            let group = Group::start("group", 2);
            let task = group.task("task");
            let step = task.step("step");
            let late = step.warning("late");

            // The step is cancelled along with the task.
            let scopes = [task.clone(), step.clone()];
            task.ok();

            let thread = thread::spawn(move || {
                drop(late);

                for scope in &scopes {
                    report(scope);
                }
            });

            thread.join().unwrap();
            group.task("other").ok();
        });

        let expected = ended([
            ("task", Outcome::Ok),
            ("task/step", Outcome::Cancelled),
            ("other", Outcome::Ok),
        ]);

        assert_eq!(outcomes(&described), expected);
        assert_eq!(described.groups.len(), 1);
        assert_eq!(described.outside, []);
        assert_eq!(described.printed, []);
        assert_eq!(described.diagnostics, []);

        for ended in &described.nodes {
            let node = &ended.node;
            assert_eq!(node.activity, None);
            assert_eq!(node.progress, None);
            assert_eq!(node.result, None);
            assert_eq!(node.output, b"");
            assert_eq!(node.warnings, []);
            assert!(node.hints.is_empty());
        }
    }

    #[test]
    fn ended_on_another_thread() {
        let described = describe(|| {
            let group = Group::start("group", 2);
            let task = group.task("task");
            let step = task.step("step");
            let alone = Step::start("alone");
            let watch = Watch::start("watch");
            let dropped = group.task("dropped");

            let thread = thread::spawn(move || {
                step.result("done");
                step.ok();
                task.fail_with(&io::Error::other("no"));
                alone.skip("not needed");
                watch.ok();
                drop(dropped);
            });

            thread.join().unwrap();
        });

        let [task, step, alone, watch, dropped] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(failed(&task.outcome).message, "no");
        assert_eq!(step.outcome, Outcome::Ok);
        assert_eq!(step.node.result.as_deref(), Some("done"));
        assert_eq!(alone.outcome, skipped("not needed"));
        assert_eq!(watch.outcome, Outcome::Ok);
        assert_eq!(dropped.outcome, Outcome::Cancelled);
    }

    #[test]
    fn handles_can_be_shared() {
        fn check<T: Send + Sync + 'static>() {}
        fn check_clone<T: Clone>() {}

        check::<Scope>();
        check_clone::<Scope>();
        check::<Group>();
        check::<Task>();
        check::<Step>();
        check::<Watch>();
        check::<Warning>();
    }

    #[test]
    fn futures_can_be_spawned() {
        fn check(_: impl Send + 'static) {}

        check(step_async("step", async { io::Result::Ok(()) }));
        check(Step::start("step").run_async(async |scope| {
            pause().await;
            scope.activity("activity");
            anyhow::Ok(())
        }));
        check(Step::start("step").run_async(|scope| async move {
            scope
                .step("inner")
                .run_async(async |_| anyhow::Ok(()))
                .await
        }));
        check(Watch::start("watch").run_async(async |watch| {
            pause().await;
            watch.activity("activity");
            anyhow::Ok(())
        }));
        check(inherit_async(pause()));
        check(inherit(|| ()));
    }

    #[test]
    fn failing_to_display_is_not_a_panic() {
        struct Broken(Cell<bool>);

        impl fmt::Display for Broken {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.set(true);
                f.write_str("half")?;
                Err(fmt::Error)
            }
        }

        let broken = Broken(Cell::new(false));
        assert_eq!(text(&broken), "half");
        assert!(broken.0.get());
    }
}
