//! What applications call to say what they are doing.

use std::error;
use std::ffi::OsStr;
use std::fmt::{self, Write};
use std::iter;
use std::mem;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use crate::diagnostic::Diagnostic;
use crate::error::Error;
use crate::host::Host;
use crate::line::format_bytes;
#[cfg(feature = "tracing01")]
use crate::log;
use crate::model::{
    self, Change, Failure, Feedback, GroupId, NodeId, Outcome, Progress, Sink, Unit,
};
use crate::output::Printable;
use crate::parallel::{Interrupt, Parallel};
use crate::program::Program;
use crate::report::{AnyError, Errors};
use crate::settings::Stream;
use crate::watch::Watch;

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
    scope: Scope,
    warning: model::Warning,
}

impl Warning {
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
        self.warning.hints.push(text(hint));
        self
    }
}

impl Drop for Warning {
    fn drop(&mut self) {
        let warning = mem::take(&mut self.warning);
        self.scope.tell(Feedback::Warning(warning));
    }
}

impl fmt::Debug for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Warning").finish_non_exhaustive()
    }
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
pub struct Scope {
    sink: Arc<dyn Sink>,
    /// The task or step this is, after those it was started in. Empty outside of
    /// one.
    path: Arc<[NodeId]>,
    /// That of the parallel run this is in, used instead of the one of the sink.
    interrupt: Option<Interrupt>,
}

impl Scope {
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
        let name = text(name);

        if let Some(parent) = self.node() {
            return Step(Node::start(self, |id| Change::StepStarted {
                id,
                parent,
                name,
            }));
        }

        let group = Group::start_in(self, None, &name, Some(1));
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
        Group::start_in(self, self.node(), name, total.into())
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
        Parallel::new(self, name)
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
        Watch::start(self, name)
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
        self.tell(Feedback::Activity(text(activity)));
    }

    /// Take back what was said with [`Scope::activity`], once it is no longer on
    /// that.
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
    ///
    ///     scope.clear_activity();
    /// }
    /// ```
    pub fn clear_activity(&self) {
        self.tell(Feedback::ClearActivity);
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
        self.tell(Feedback::Progress(Progress {
            unit: Unit::Items,
            done: count(done),
            total: total.into().map(count),
        }));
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
        self.tell(Feedback::Progress(Progress {
            unit: Unit::Bytes,
            done,
            total: total.into(),
        }));
    }

    /// Take back how far this has come, be it items or bytes, once a part which
    /// can't be counted follows.
    ///
    /// The tasks of a group are still counted.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn install(scope: &Scope, total: u64) {
    ///     scope.progress_bytes(total, total);
    ///     scope.clear_progress();
    ///     scope.activity("unpacking");
    /// }
    /// ```
    pub fn clear_progress(&self) {
        self.tell(Feedback::ClearProgress);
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
        self.tell(Feedback::Result(text(result)));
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
        self.tell(Feedback::Output(output.as_ref().to_vec()));
    }

    /// Say something worth keeping, where nothing is wrong.
    ///
    /// It is shown right away and stays, also in plain output, but not with `-q`.
    /// Use [`Scope::result`] for what came out of this in a few words, and
    /// [`Scope::warning`] if something isn't right.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn deploy(scope: &Scope, host: &str) {
    ///     scope.note(format_args!("logging into {host}"));
    /// }
    /// ```
    pub fn note(&self, note: impl fmt::Display) {
        self.tell(Feedback::Note(text(note)));
    }

    /// Describe a program which this runs, with its arguments.
    ///
    /// fanfare doesn't run it: say when it starts with [`Program::start`], and
    /// then pass on what it prints and how it ended. It is shown with
    /// `--verbose`, quoted so that it can be pasted into a shell, and with how
    /// long it took. What it prints is shown as with [`Scope::output`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    /// use std::process::Command;
    ///
    /// use fanfare::{Exit, Scope};
    ///
    /// fn build(scope: &Scope) -> io::Result<()> {
    ///     let args = ["build", "--release"];
    ///     let process = scope.program("cargo", args).start();
    ///     let output = Command::new("cargo").args(args).output()?;
    ///     process.output(&output.stderr);
    ///     process.end(output.status.code().map_or(Exit::Unknown, Exit::Code));
    ///     Ok(())
    /// }
    /// ```
    pub fn program<I>(&self, program: impl AsRef<OsStr>, args: I) -> Program
    where
        I: IntoIterator,
        I::Item: AsRef<OsStr>,
    {
        Program::new(self, program, args)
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
        Warning {
            scope: self.clone(),
            warning: model::Warning::new(text(warning)),
        }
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
        self.tell(Feedback::Hint(text(hint)));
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
        if let Some(node) = self.node() {
            self.send(Change::TaskSkipped {
                node,
                reason: text(reason),
            });
        }
    }

    /// Print what the command was run for to stdout: a [`List`], a [`Table`], a
    /// [`Diff`] or [`Data`].
    ///
    /// It is written once the task this is a part of is over, or once the run is
    /// over if this is outside of any task.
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
    /// [`Data`]: crate::Data
    pub fn print(&self, result: impl Printable) {
        if !self.is_over() {
            self.send(Change::Printed {
                node: self.node(),
                printed: result.seal().0,
            });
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
        // NB: The sink would take it as one from outside of any task.
        if !self.is_over() {
            self.send(Change::Diagnostic {
                node: self.node(),
                diagnostic,
            });
        }
    }

    /// What is set once this is to stop, such as [by Ctrl-C].
    ///
    /// It is that of the parallel run this is in, or else that of the
    /// application.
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
        let interrupt = self.stopped_by().cloned().unwrap_or_default();
        interrupt.in_host(self.host().cloned())
    }

    /// Whether what is running is redrawn in place, as opposed to only printing
    /// lines which stay. [`Flags`](crate::Flags) documents what decides it.
    ///
    /// This is for output the application writes itself, such as a summary which
    /// is only needed when there is no live progress. What goes through fanfare
    /// doesn't need it. It is `false` for a
    /// [`Recorder`](crate::testing::Recorder).
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    ///
    /// fn fetch(scope: &Scope) {
    ///     // A fetcher which draws its own progress is told not to while live.
    ///     let is_quiet = scope.is_live();
    ///     # let _ = is_quiet;
    /// }
    /// ```
    pub fn is_live(&self) -> bool {
        self.sink.is_live()
    }

    /// Whether what the application writes to `stream` itself is to be coloured.
    /// [`Flags`](crate::Flags) documents what decides it.
    ///
    /// What goes through fanfare doesn't need this. It is `false` for a
    /// [`Recorder`](crate::testing::Recorder).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{self, Write};
    ///
    /// use fanfare::{Scope, Stream};
    ///
    /// fn usage(scope: &Scope, out: &mut impl Write) -> io::Result<()> {
    ///     if scope.is_colored(Stream::Stdout) {
    ///         writeln!(out, "\x1b[1mUsage:\x1b[0m ship <service>")
    ///     } else {
    ///         writeln!(out, "Usage: ship <service>")
    ///     }
    /// }
    /// ```
    pub fn is_colored(&self, stream: Stream) -> bool {
        self.sink.is_colored(stream)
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
        log::span(self)
    }
}

/// What the rest of fanfare asks of a scope.
impl Scope {
    /// What is outside of any task.
    pub(crate) fn new(sink: Arc<dyn Sink>) -> Self {
        Self {
            sink,
            path: Arc::default(),
            interrupt: None,
        }
    }

    /// That of a task or step which is started in this.
    pub(crate) fn with_node(&self, node: NodeId) -> Self {
        Self {
            path: self.path.iter().copied().chain([node]).collect(),
            ..self.clone()
        }
    }

    /// The same, with what stops the work which is done in it.
    pub(crate) fn with_interrupt(self, interrupt: Interrupt) -> Self {
        Self {
            interrupt: Some(interrupt),
            ..self
        }
    }

    pub(crate) fn sink(&self) -> &Arc<dyn Sink> {
        &self.sink
    }

    pub(crate) fn node(&self) -> Option<NodeId> {
        self.path.last().copied()
    }

    pub(crate) fn path(&self) -> &Arc<[NodeId]> {
        &self.path
    }

    pub(crate) fn host(&self) -> Option<&Arc<dyn Host>> {
        self.sink.host()
    }

    pub(crate) fn stopped_by(&self) -> Option<&Interrupt> {
        self.interrupt.as_ref().or_else(|| self.sink.interrupt())
    }

    /// Whether the task or step this is has ended, or the whole run.
    pub(crate) fn is_over(&self) -> bool {
        self.sink.is_over() || self.node().is_some_and(|node| !self.sink.is_running(node))
    }

    /// Whether the whole run has ended, or is to.
    pub(crate) fn is_stopped(&self) -> bool {
        self.sink.is_over() || self.stopped_by().is_some_and(Interrupt::is_set)
    }

    /// Whether a step of this failed with this already.
    fn is_told(&self, failure: &Failure) -> bool {
        self.node()
            .is_some_and(|node| self.sink.is_told(node, failure))
    }

    pub(crate) fn send(&self, change: Change) {
        self.sink.send(change);
    }

    pub(crate) fn tell(&self, feedback: Feedback) {
        self.send(Change::Feedback {
            node: self.node(),
            feedback,
        });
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
    /// What it was started in.
    scope: Scope,
}

impl Group {
    /// Start a group which is a part of `parent`, if there is one.
    pub(crate) fn start_in(
        scope: &Scope,
        parent: Option<NodeId>,
        name: impl fmt::Display,
        total: Option<usize>,
    ) -> Self {
        let id = scope.sink.ids().group();

        scope.send(Change::GroupStarted {
            id,
            parent,
            name: text(name),
            total: total.map(count),
        });

        Self {
            id,
            scope: scope.clone(),
        }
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
        self.scope.send(Change::GroupTotal {
            id: self.id,
            total: count(total),
        });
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
        Node::start(&self.scope, |id| change(id, self.id))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.scope.send(Change::GroupEnded { id: self.id });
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
                let result = body(&self);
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
                let result = body(Scope::clone(&self)).await;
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
    pub(crate) scope: Scope,
    took: Option<Duration>,
    is_over: bool,
    /// The group of a task which is the only one in it. It ends after the task,
    /// since fields are dropped last.
    pub(crate) group: Option<Group>,
}

impl Node {
    /// Start what `change` says, which is a task or step in `scope`.
    pub(crate) fn start(scope: &Scope, change: impl FnOnce(NodeId) -> Change) -> Self {
        let id = scope.sink.ids().node();
        scope.send(change(id));

        Self {
            scope: scope.with_node(id),
            took: None,
            is_over: false,
            group: None,
        }
    }

    /// One which never ran, since `scope` is over.
    pub(crate) fn ignored(scope: &Scope) -> Self {
        Self {
            scope: scope.clone(),
            took: None,
            is_over: true,
            group: None,
        }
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
        let scope = &self.scope;

        let is_interrupted =
            scope.stopped_by().is_some_and(Interrupt::is_set) || was_interrupted(error.as_error());

        let report = match scope.sink.errors() {
            Some(errors) => errors.report(error),
            None => Errors::new().report(error),
        };

        // NB: What failed before the interrupt can still be on its way out.
        if is_interrupted && !has_failed_tasks(error) && !scope.is_told(report.failure()) {
            scope.tell(Feedback::Interrupted(report.into_failure()));
            self.end(Outcome::Cancelled);
            return true;
        }

        let (feedback, outcome) = report.into_outcome();

        for feedback in feedback {
            scope.tell(feedback);
        }

        self.end(outcome);
        false
    }

    fn finish(&mut self, outcome: Outcome) {
        if mem::replace(&mut self.is_over, true) {
            return;
        }

        if let Some(id) = self.scope.node() {
            self.scope.send(Change::Ended {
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
    use std::future;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::{Pin, pin};
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};
    use std::thread;

    use super::*;
    use crate::model::Ids;
    use crate::model::record::{Described, Record};
    use crate::output::{Diff, List, Printed, Table};
    use crate::testing::Recorder;

    #[derive(Default)]
    struct TestSink {
        record: Mutex<Record>,
        ids: Ids,
        errors: Option<Errors>,
    }

    impl Sink for TestSink {
        fn send(&self, change: Change) {
            self.record.lock().unwrap().apply(change, Duration::ZERO);
        }

        fn ids(&self) -> &Ids {
            &self.ids
        }

        fn errors(&self) -> Option<&Errors> {
            self.errors.as_ref()
        }

        fn is_running(&self, node: NodeId) -> bool {
            self.record.lock().unwrap().is_running(node)
        }
    }

    fn describe_with(errors: Option<Errors>, f: impl FnOnce(&Scope)) -> Described {
        let sink = Arc::new(TestSink {
            errors,
            ..TestSink::default()
        });

        f(&Scope::new(sink.clone()));
        let record = std::mem::take(&mut *sink.record.lock().unwrap());
        record.finish(Duration::ZERO)
    }

    fn describe(f: impl FnOnce(&Scope)) -> Described {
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

        let described = describe(|scope| {
            _ = scope.step("packing").run(|scope| {
                scope.result(bytes(48_200_000));
                io::Result::Ok(())
            });
        });

        let packing = &described.nodes[0].node;
        assert_eq!(packing.result.as_deref(), Some("48.2 MB"));
    }

    #[test]
    fn steps_nest() {
        let described = describe(|scope| {
            let group = scope.group("upgrade", 1);

            let value = group.task("kick").run(|scope| {
                scope.step("outer").run(|scope| {
                    scope.step("inner").run(|_| io::Result::Ok(()))?;
                    scope.step("skipped").skip("not needed");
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
        let described = describe(|scope| {
            let outer = scope.step("outer");

            _ = outer.step("inner").run(|scope| {
                scope.activity("inner");
                scope.progress(1, 2);
                scope.result(3);
                scope.warning("careful").hint("slow down").hint("look");
                scope.hint("do this");
                scope.output("one");
                scope.output(b"two");
                io::Result::Ok(())
            });

            outer.activity("outer");
            outer.progress_bytes(5, None);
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
        let described = describe(|scope| {
            scope.warning("outside");
            scope
                .step("building")
                .run(|scope| scope.step("compiling").run(|_| io::Result::Ok(())))
                .unwrap();
            scope.step("signing").skip("no key");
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
        let described = describe(|scope| {
            scope.skip_task("nobody hears this");

            let group = scope.group("deploy", 2);

            let result = group.task("api").run(|scope| {
                scope.step("checking").run(|scope| {
                    scope.skip_task("already deployed");
                    io::Result::Ok(())
                })
            });

            result.unwrap();

            let result = group.task("web").run(|scope| {
                scope.skip_task("not needed");
                Err::<(), _>(io::Error::other("no"))
            });

            result.unwrap_err();

            scope
                .step("alone")
                .run(|scope| {
                    scope.skip_task("not needed");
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
        let described = describe(|scope| {
            let error = scope
                .step("reading")
                .run(|_| Err::<(), _>(anyhow::anyhow!("not found").context("Reading config")));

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

        let described = describe_with(Some(errors), |scope| {
            _ = scope
                .step("one")
                .run(|_| Err::<(), _>(io::Error::other("not found")));
            scope.step("two").fail_with(&fmt::Error);
            scope.step("three").fail();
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
        let described = describe(|scope| {
            let group = scope.group("group", None);
            group.total(3);
            let task = group.task("dropped");
            let _inside = task.step("inside");
            drop(task);
            let _running = group.task("running");
            drop(group);
            drop(scope.step("step"));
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
        let described = describe(|scope| {
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                scope.step("outer").run(|scope| {
                    scope
                        .step("inner")
                        .run(|_| -> io::Result<()> { panic!("on purpose") })
                })
            }));

            assert!(panicked.is_err());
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

        let described = describe(|scope| {
            scope.step("told").took(took).ok();
            scope.step("not told").ok();
        });

        assert_eq!(described.nodes[0].took, took);
        assert_eq!(described.nodes[1].took, Duration::ZERO);
    }

    #[test]
    fn futures_at_the_same_time() {
        async fn work(scope: Scope, name: &str) -> io::Result<()> {
            scope
                .step(name)
                .run_async(async |scope| {
                    pause().await;
                    scope.step("inside").run(|_| io::Result::Ok(()))?;
                    scope.result(name);
                    Ok(())
                })
                .await
        }

        let described = describe(|scope| {
            let group = scope.group("group", 2);
            let mut one = pin!(group.task("one").run_async(|scope| work(scope, "a")));
            let mut two = pin!(group.task("two").run_async(|scope| work(scope, "b")));

            assert!(poll(one.as_mut()).is_pending());
            assert!(poll(two.as_mut()).is_pending());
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
        struct Warn(Scope);

        impl Drop for Warn {
            fn drop(&mut self) {
                self.0.warning("left behind");
            }
        }

        let described = describe(|scope| {
            drop(
                scope
                    .step("never polled")
                    .run_async(async |_| io::Result::Ok(())),
            );

            let mut future = Box::pin(scope.step("polled").run_async(async |scope| {
                let _warn = Warn(scope);
                pause().await;
                io::Result::Ok(())
            }));

            assert!(poll(future.as_mut()).is_pending());
        });

        let expected = ended([
            ("never polled", Outcome::Cancelled),
            ("polled", Outcome::Cancelled),
        ]);

        assert_eq!(outcomes(&described), expected);
        let expected = [model::Warning::new("left behind")];
        assert_eq!(described.nodes[1].node.warnings, expected);
    }

    #[test]
    fn warnings_are_about_where_they_were_made() {
        let described = describe(|scope| {
            let outer = scope.step("outer");
            let inner = outer.step("inner");
            let late = inner.warning("late");
            outer.warning("from outer");
            drop(late.hint("look"));

            let too_late = inner.warning("too late");
            inner.ok();
            drop(too_late);
            outer.ok();
        });

        let [outer, inner] = &described.nodes[..] else {
            panic!("{described:?}");
        };

        assert_eq!(outer.node.warnings, [model::Warning::new("from outer")]);
        let messages = inner.node.warnings.iter().map(|w| w.message.as_str());
        assert_eq!(messages.collect::<Vec<_>>(), ["late"]);
        assert_eq!(inner.node.warnings[0].hints, ["look"]);
        assert_eq!(described.outside, []);
    }

    #[test]
    fn other_threads() {
        let described = describe(|scope| {
            let outer = scope.step("outer");

            let closure = outer.step("closure");

            let future = outer.step("future").run_async(async |scope| {
                scope.step("inside").ok();
                io::Result::Ok(())
            });

            let thread = thread::spawn(move || {
                closure.run(|_| io::Result::Ok(())).unwrap();
                assert!(poll(pin!(future)).is_ready());
            });

            thread.join().unwrap();
            outer.ok();
        });

        let expected = ended([
            ("outer", Outcome::Ok),
            ("outer/closure", Outcome::Ok),
            ("outer/future", Outcome::Ok),
            ("outer/future/inside", Outcome::Ok),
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
        scope.note("note");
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
        let described = describe(|scope| {
            let group = scope.group("group", 1);
            let task = group.task("a");
            report(&task);
            task.ok();

            let step = scope.step("b");
            report(&step);
            step.ok();

            let watch = scope.watch("c");
            report(&watch);
            watch.ok();
        });

        assert_eq!(described.outside, []);
        let printed_in = described.printed.iter().map(|(node, printed)| {
            let node = described.nodes.iter().find(|n| Some(n.node.id) == *node);
            (node.map(|n| n.node.task.as_str()), printed.clone())
        });

        let expected = ["a", "b", "c"]
            .into_iter()
            .flat_map(|name| printed().map(|printed| (Some(name), printed)));

        assert_eq!(printed_in.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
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
            assert_eq!(node.notes, ["note"]);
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
        let described = describe(|scope| {
            let group = scope.group("group", 1);

            let value = group.task("task").run(|task| {
                task.activity("from within");

                task.step("step").run(|step| {
                    task.result("of the task");
                    step.result("of the step");
                    io::Result::Ok(1)
                })
            });

            assert_eq!(value.unwrap(), 1);

            let future = scope.step("future").run_async(|scope| async move {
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
        let described = describe(|scope| {
            let value = scope.step("ok").end(io::Result::Ok(1));
            assert_eq!(value.unwrap(), 1);

            let error = scope
                .step("failed")
                .end(Err::<(), _>(io::Error::other("no")));
            assert_eq!(error.unwrap_err().to_string(), "no");
        });

        assert_eq!(described.nodes[0].outcome, Outcome::Ok);
        assert_eq!(failed(&described.nodes[1].outcome).message, "no");
    }

    #[test]
    fn scopes_which_are_over_are_ignored() {
        let described = describe(|scope| {
            let group = scope.group("group", 2);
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
            assert!(node.notes.is_empty());
            assert!(node.hints.is_empty());
        }
    }

    #[test]
    fn ended_on_another_thread() {
        let described = describe(|scope| {
            let group = scope.group("group", 2);
            let task = group.task("task");
            let step = task.step("step");
            let alone = scope.step("alone");
            let watch = scope.watch("watch");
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

        let scope = Recorder::new();

        check(scope.step("step").run_async(async |scope| {
            pause().await;
            scope.activity("activity");
            anyhow::Ok(())
        }));
        check(scope.step("step").run_async(|scope| async move {
            scope
                .step("inner")
                .run_async(async |_| anyhow::Ok(()))
                .await
        }));
        check(scope.watch("watch").run_async(async |watch| {
            pause().await;
            watch.activity("activity");
            anyhow::Ok(())
        }));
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
