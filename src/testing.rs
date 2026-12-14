//! What was described, for tests of applications.
//!
//! A [`Recorder`] is a [`Scope`] to give to what is tested, and returns what was
//! described once it is ended. A test asks that for a task or step by its name,
//! and how it went. How any of it looks in a terminal is not part of it, so a new
//! look doesn't break a test.
//!
//! [`record`] is a short form which runs a closure, and [`record_async`] one for
//! a future.
//!
//! What the command was run for, such as a [`List`], is in
//! [`Described::results`].
//!
//! Asking for something which isn't there panics with everything which was
//! described.
//!
//! # Examples
//!
//! ```
//! use std::io;
//!
//! use fanfare::Scope;
//! use fanfare::testing::{Outcome, Recorder};
//!
//! fn build(scope: &Scope, repo: &str, changed: bool) -> io::Result<()> {
//!     scope.step(repo).run(|scope| {
//!         let step = scope.step("cargo build");
//!
//!         if !changed {
//!             step.skip("nothing changed");
//!             return Ok(());
//!         }
//!
//!         step.warning("no license file");
//!         step.ok();
//!         Ok(())
//!     })
//! }
//!
//! let recorder = Recorder::new();
//! build(&recorder, "repos/a", false)?;
//! build(&recorder, "repos/b", true)?;
//! let described = recorder.end();
//!
//! let step = described.task("repos/a").step("cargo build");
//! assert_eq!(step.outcome(), Outcome::Skipped("nothing changed"));
//!
//! let step = described.task("repos/b").step("cargo build");
//! assert_eq!(step.outcome(), Outcome::Ok);
//! assert_eq!(step.warnings(), ["no license file"]);
//! # io::Result::Ok(())
//! ```
//!
//! # Questions
//!
//! Nobody is there to answer a question, so it fails as it does without a
//! terminal. [`Recorder::answer`] answers it instead. What was asked is in
//! [`Described::questions`], and a program run through [`interactive`] is run.
//!
//! # Threads
//!
//! Tests which run at the same time don't see each other. What another thread
//! reports through a [`Scope`] of the recorder is recorded like anything else,
//! and is ignored once the recorder has ended.
//!
//! Functions such as [`warning()`](crate::warning()) have no scope, and are only
//! recorded in what [`record`] and [`record_async`] run. A thread started there
//! takes part through [`inherit`] or [`inherit_async`], as it has to outside of
//! tests.
//!
//! # Ctrl-C
//!
//! What is recorded stops as it does after Ctrl-C once [`Scope::interrupt`] of
//! the recorder is set:
//!
//! ```
//! use std::io;
//!
//! use fanfare::Scope;
//! use fanfare::testing::{Outcome, Recorder};
//!
//! fn upload(scope: &Scope) -> io::Result<()> {
//!     scope.step("uploading").run(|scope| {
//!         if scope.interrupt().is_set() {
//!             return Err(io::Error::other("interrupted"));
//!         }
//!
//!         Ok(())
//!     })
//! }
//!
//! let recorder = Recorder::new();
//! recorder.interrupt().set();
//! assert!(upload(&recorder).is_err());
//!
//! let described = recorder.end();
//! assert_eq!(described.task("uploading").outcome(), Outcome::Cancelled);
//! ```
//!
//! # Log events
//!
//! Events from `tracing` are recorded by [`Recorder::log_layer`], which a test
//! puts in a subscriber of its own. An event is from the task or step whose
//! [`Scope::span`] it happened in:
//!
//! ```
//! use fanfare::Scope;
//! use fanfare::testing::Recorder;
//! use tracing_subscriber::prelude::*;
//!
//! fn update(scope: &Scope) {
//!     let step = scope.step("updating");
//!     step.span().in_scope(|| tracing::info!(files = 3, "updated"));
//!     step.ok();
//! }
//!
//! let recorder = Recorder::new();
//! let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
//! tracing::subscriber::with_default(subscriber, || update(&recorder));
//!
//! let described = recorder.end();
//! assert_eq!(described.task("updating").logs()[0].message(), "updated");
//! ```
//!
//! That subscriber is only there for one thread, and a future is given one with
//! [`with_subscriber`]. What is run by [`Parallel`], or
//! wrapped in [`inherit`] or [`inherit_async`], has it as well.
//!
//! Events from the `log` crate are not seen, since it only has a logger for the
//! whole process. Tests which need them can install one which passes them on to
//! the subscriber of each thread. This still keeps them apart:
//!
//! ```standalone_crate
//! use fanfare::testing::Recorder;
//! use tracing_log::LogTracer;
//! use tracing_subscriber::prelude::*;
//!
//! // Only once for all tests.
//! LogTracer::init()?;
//!
//! let recorder = Recorder::new();
//! let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
//! tracing::subscriber::with_default(subscriber, || log::info!("from the log crate"));
//! assert_eq!(recorder.end().logs()[0].message(), "from the log crate");
//! # Ok::<_, Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Parallel`]: crate::Parallel
//! [`with_subscriber`]: tracing::instrument::WithSubscriber::with_subscriber
//! [`interactive`]: crate::interactive()
//! [`inherit`]: crate::inherit
//! [`inherit_async`]: crate::inherit_async

use std::collections::HashMap;
use std::fmt::{self, Write};
use std::mem;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use crate::describe::{Scope, inherit_async, text};
use crate::diagnostic::{Diagnostic, Severity};
use crate::error::Error;
use crate::log::LogLayer;
use crate::model::record::{self, Record};
use crate::model::state::Kind;
use crate::model::{
    self, Change, Current, Failure, Feedback, Level, LogEvent, NodeId, Progress, Sink,
};
use crate::output::{Cell, Diff, List, Printed, Table};
use crate::parallel::Interrupt;
use crate::prompt::Asking;
use crate::report::Errors;

/// Run `f`, and return what it does along with what it described.
///
/// It is given the [`Scope`] of a [`Recorder`], which is ended once it returns.
/// Tasks and steps which are still running by then are cancelled.
///
/// # Examples
///
/// ```
/// use fanfare::testing;
///
/// let (count, described) = testing::record(|scope| {
///     scope.warning("no license file");
///     3
/// });
///
/// assert_eq!(count, 3);
/// assert_eq!(described.warnings(), ["no license file"]);
/// ```
pub fn record<T>(f: impl FnOnce(&Scope) -> T) -> (T, Described) {
    Recorder::new().record(f)
}

/// Run the future `f` returns, and return what it does along with what it
/// described.
///
/// This is [`record`] for a future. Any async runtime will do.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::testing::{self, Outcome};
///
/// async fn fetches() {
///     let (result, described) = testing::record_async(async |scope| {
///         scope.step("fetching").run_async(async |_| io::Result::Ok(())).await
///     })
///     .await;
///
///     assert!(result.is_ok());
///     assert_eq!(described.task("fetching").outcome(), Outcome::Ok);
/// }
/// ```
pub async fn record_async<F>(f: impl FnOnce(Scope) -> F) -> (F::Output, Described)
where
    F: Future,
{
    Recorder::new().record_async(f).await
}

/// Records what is reported to it, until it is ended.
///
/// This dereferences to a [`Scope`] which is outside of any task, so give it to
/// what is tested. It belongs to neither the process nor the thread: there can be
/// several at once, and any thread can report to one.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::testing::{Outcome, Recorder};
/// use fanfare::{Errors, Scope};
///
/// fn fetch(scope: &Scope) -> io::Result<()> {
///     scope.step("fetching").run(|_| Err(io::Error::other("offline")))
/// }
///
/// let errors = Errors::new().on(|_: &io::Error, report| report.hint("try again"));
///
/// let recorder = Recorder::new().errors(errors);
/// assert!(fetch(&recorder).is_err());
/// let described = recorder.end();
///
/// assert_eq!(described.task("fetching").outcome(), Outcome::Failed);
/// assert_eq!(described.task("fetching").hints(), ["try again"]);
/// ```
#[must_use = "what was described is returned by `end`"]
pub struct Recorder {
    state: Arc<State>,
    scope: Scope,
    logs: OnceLock<LogLayer>,
}

impl Recorder {
    /// Start a recorder which knows nothing about any error.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    /// recorder.hint("try again");
    /// assert_eq!(recorder.end().hints(), ["try again"]);
    /// ```
    pub fn new() -> Self {
        Self::with_state(Arc::default(), None, OnceLock::new())
    }

    fn with_state(state: Arc<State>, errors: Option<Errors>, logs: OnceLock<LogLayer>) -> Self {
        let sink = Arc::new(Recording {
            state: state.clone(),
            errors,
        });

        if let Some(layer) = logs.get() {
            layer.connect(Arc::downgrade(&sink) as _);
        }

        Self {
            state,
            scope: Scope(Some(Current::new(sink, None))),
            logs,
        }
    }

    /// Use what the application knows about its errors, which is where hints
    /// come from.
    ///
    /// It isn't used by what was started before this.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Errors;
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new().errors(Errors::new());
    /// # drop(recorder);
    /// ```
    pub fn errors(self, errors: Errors) -> Self {
        Self::with_state(self.state, Some(errors), self.logs)
    }

    /// Answer `question` by typing `answer`, where an empty one is Enter alone.
    ///
    /// This answers it once. If it is asked more often, or again since the answer
    /// made no sense, the answers are used in the order they were added. Once
    /// there is none left it fails as it does without a terminal.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Confirm, Error, Scope};
    ///
    /// fn delete(scope: &Scope) -> Result<bool, Error> {
    ///     scope.step("deleting").run(|_| {
    ///         Confirm::new("delete 14 images?", "pass `--yes` to agree to it").ask()
    ///     })
    /// }
    ///
    /// let recorder = Recorder::new().answer("delete 14 images?", "yes");
    /// assert!(delete(&recorder)?);
    ///
    /// let recorder = Recorder::new();
    /// assert!(delete(&recorder).is_err());
    ///
    /// let described = recorder.end();
    /// assert_eq!(described.task("deleting").hints(), ["pass `--yes` to agree to it"]);
    /// # Ok::<_, Error>(())
    /// ```
    pub fn answer(self, question: impl fmt::Display, answer: impl fmt::Display) -> Self {
        lock(&self.state.answers).push((text(question), text(answer)));
        self
    }

    /// What records the events of a `tracing` subscriber it is put in, at every
    /// level which that lets through.
    ///
    /// See the [module](self#log-events) for more.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    ///
    /// let (_, described) = tracing::subscriber::with_default(subscriber, || {
    ///     recorder.record(|_| tracing::info!("updated"))
    /// });
    ///
    /// assert_eq!(described.logs()[0].message(), "updated");
    /// ```
    pub fn log_layer(&self) -> LogLayer {
        let layer = self.logs.get_or_init(|| {
            let layer = LogLayer::for_threads();

            if let Some(current) = &self.scope.0 {
                layer.connect(Arc::downgrade(current.sink()));
            }

            layer
        });

        layer.clone()
    }

    /// End this, and return what was described.
    ///
    /// Tasks and steps which are still running are cancelled. What is reported
    /// later, such as by a thread which is still running, is ignored.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{Outcome, Recorder};
    ///
    /// let recorder = Recorder::new();
    /// recorder.step("signing").skip("no key");
    ///
    /// let described = recorder.end();
    /// assert_eq!(described.task("signing").outcome(), Outcome::Skipped("no key"));
    /// ```
    pub fn end(self) -> Described {
        self.state.finish()
    }

    /// Run `f` and end this, as [`record`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    ///
    /// let (_, described) = Recorder::new().record(|scope| scope.step("signing").skip("no key"));
    /// assert_eq!(described.tasks().len(), 1);
    /// ```
    pub fn record<T>(self, f: impl FnOnce(&Scope) -> T) -> (T, Described) {
        let value = self.enter(|| f(&self));
        (value, self.end())
    }

    /// Run the future `f` returns and end this, as [`record_async`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    ///
    /// async fn skips() {
    ///     let (_, described) = Recorder::new()
    ///         .record_async(async |scope| scope.step("signing").skip("no key"))
    ///         .await;
    ///
    ///     assert_eq!(described.tasks().len(), 1);
    /// }
    /// ```
    pub async fn record_async<F>(self, f: impl FnOnce(Scope) -> F) -> (F::Output, Described)
    where
        F: Future,
    {
        let future = self.enter(|| inherit_async(f(self.scope.clone())));
        (future.await, self.end())
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for Recorder {
    type Target = Scope;

    fn deref(&self) -> &Scope {
        &self.scope
    }
}

impl fmt::Debug for Recorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recorder").finish_non_exhaustive()
    }
}

struct Recording {
    state: Arc<State>,
    errors: Option<Errors>,
}

struct State {
    /// `None` once it is over.
    record: Mutex<Option<Record>>,
    interrupt: Interrupt,
    /// What is typed for each question, in order.
    answers: Mutex<Vec<(String, String)>>,
    /// What was asked, and the task or step which did.
    questions: Mutex<Vec<(Option<NodeId>, String)>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            record: Mutex::new(Some(Record::default())),
            interrupt: Interrupt::new(),
            answers: Mutex::default(),
            questions: Mutex::default(),
        }
    }
}

impl State {
    fn finish(&self) -> Described {
        let record = mem::take(&mut *lock(&self.record));
        // Nothing is answered from here on.
        lock(&self.answers).clear();
        let questions = mem::take(&mut *lock(&self.questions));
        Described::new(record.unwrap_or_default().finish(Duration::ZERO), questions)
    }

    /// The next thing which is typed for a question.
    fn type_answer(&self, question: &str) -> Option<String> {
        let mut answers = lock(&self.answers);
        let index = answers.iter().position(|(q, _)| q == question)?;
        Some(answers.remove(index).1)
    }
}

impl Sink for Recording {
    fn send(&self, change: Change) {
        let mut record = lock(&self.state.record);

        if let Some(record) = &mut *record {
            // How long things take is not recorded, so no time ever passes.
            record.apply(change, Duration::ZERO);
        }
    }

    fn errors(&self) -> Option<&Errors> {
        self.errors.as_ref()
    }

    fn interrupt(&self) -> Option<&Interrupt> {
        Some(&self.state.interrupt)
    }

    fn is_over(&self) -> bool {
        lock(&self.state.record).is_none()
    }

    fn is_running(&self, node: NodeId) -> bool {
        lock(&self.state.record)
            .as_ref()
            .is_some_and(|r| r.is_running(node))
    }

    fn is_told(&self, node: NodeId, failure: &Failure) -> bool {
        lock(&self.state.record)
            .as_ref()
            .is_some_and(|r| r.is_told(node, failure))
    }

    fn ask(&self, asking: Asking<'_>, _: &dyn Fn() -> bool) -> Result<String, Error> {
        let question = asking.question;
        lock(&self.state.questions).push((asking.node, question.text().to_owned()));

        while let Some(typed) = self.state.type_answer(question.text()) {
            if let Ok(answer) = question.accept(&typed) {
                return Ok(answer);
            }
        }

        Err(question.without_terminal())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Everything which was described while something was recorded.
///
/// Two of these are equal if the same was described in the same order. How long
/// it took makes no difference.
///
/// This is displayed as text which is meant to be read, and which can change at
/// any time. A test should not compare it.
///
/// # Examples
///
/// ```
/// use fanfare::Scope;
/// use fanfare::testing::{self, Outcome};
///
/// let publish = |scope: &Scope| scope.step("publishing").skip("not public");
///
/// let (_, described) = testing::record(publish);
/// let (_, again) = testing::record(publish);
///
/// assert_eq!(described.task("publishing").outcome(), Outcome::Skipped("not public"));
/// assert_eq!(described, again);
/// ```
#[derive(Clone, PartialEq)]
pub struct Described {
    groups: Vec<GroupData>,
    nodes: Vec<NodeData>,
    outside: Vec<Feedback>,
    logs: Vec<LogData>,
    diagnostics: Vec<DiagnosticData>,
    questions: Vec<QuestionData>,
    printed: Vec<Printed>,
}

// These refer to each other by index, since no two recordings have the same
// ids.

#[derive(Clone, PartialEq)]
struct GroupData {
    /// The task or step it was started in.
    parent: Option<usize>,
    name: String,
    total: Option<u64>,
}

#[derive(Clone, PartialEq)]
struct NodeData {
    /// `None` for a step.
    group: Option<usize>,
    /// What it is a step of, or `None` for a task.
    parent: Option<usize>,
    name: String,
    kind: Kind,
    outcome: model::Outcome,
    only_skipped: bool,
    activity: Option<String>,
    progress: Option<Progress>,
    output: Vec<u8>,
    warnings: Vec<model::Warning>,
    hints: Vec<String>,
    result: Option<String>,
}

impl NodeData {
    fn failure(&self) -> Option<&Failure> {
        match &self.outcome {
            model::Outcome::Failed(failure) => failure.as_ref(),
            _ => None,
        }
    }

    fn hints(&self) -> impl Iterator<Item = &str> {
        let failure = self.failure().into_iter().flat_map(|f| &f.hints);
        self.hints.iter().chain(failure).map(String::as_str)
    }
}

#[derive(Clone, PartialEq)]
struct LogData {
    node: Option<usize>,
    event: LogEvent,
}

#[derive(Clone, PartialEq)]
struct QuestionData {
    node: Option<usize>,
    question: String,
}

#[derive(Clone, PartialEq)]
struct DiagnosticData {
    node: Option<usize>,
    diagnostic: Diagnostic,
}

impl Described {
    fn new(described: record::Described, questions: Vec<(Option<NodeId>, String)>) -> Self {
        let groups = described.groups.iter().zip(0..);
        let groups: HashMap<_, usize> = groups.map(|(g, n)| (g.group.id, n)).collect();

        let nodes = described.nodes.iter().zip(0..);
        let nodes: HashMap<_, usize> = nodes.map(|(node, n)| (node.node.id, n)).collect();

        Self {
            groups: described
                .groups
                .into_iter()
                .map(|g| GroupData {
                    parent: g.group.parent.and_then(|id| nodes.get(&id).copied()),
                    name: g.group.name,
                    total: g.group.total,
                })
                .collect(),
            nodes: described
                .nodes
                .into_iter()
                .map(|ended| {
                    let node = ended.node;

                    let (group, parent) = match (node.nested_in, node.parent) {
                        (None, Some(parent)) => (None, nodes.get(&parent).copied()),
                        (nested_in, _) => {
                            let group = nested_in.unwrap_or(node.group);
                            (groups.get(&group).copied(), None)
                        }
                    };

                    NodeData {
                        group,
                        parent,
                        name: node.name().to_owned(),
                        outcome: ended.outcome,
                        only_skipped: node.only_skipped(),
                        kind: node.kind,
                        activity: node.activity,
                        progress: node.progress,
                        output: node.output,
                        warnings: node.warnings,
                        hints: node.hints,
                        result: node.result,
                    }
                })
                .collect(),
            outside: described.outside,
            logs: described
                .logs
                .into_iter()
                .map(|(node, event)| LogData {
                    node: node.and_then(|id| nodes.get(&id).copied()),
                    event,
                })
                .collect(),
            diagnostics: described
                .diagnostics
                .into_iter()
                .map(|(node, diagnostic)| DiagnosticData {
                    node: node.and_then(|id| nodes.get(&id).copied()),
                    diagnostic,
                })
                .collect(),
            questions: questions
                .into_iter()
                .map(|(node, question)| QuestionData {
                    node: node.and_then(|id| nodes.get(&id).copied()),
                    question,
                })
                .collect(),
            printed: described
                .printed
                .into_iter()
                // Nothing is printed for a file which didn't change.
                .filter(|p| !matches!(p, Printed::Diff(diff) if diff.old_text() == diff.new_text()))
                .collect(),
        }
    }

    /// Every group, in the order they were started. That includes those which were
    /// started in a task or step, see [`DescribedNode::groups`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Group, testing};
    ///
    /// let (_, described) = testing::record(|_| drop(Group::start("upgrade", 12)));
    /// assert_eq!(described.groups()[0].name(), "upgrade");
    /// ```
    pub fn groups(&self) -> Vec<DescribedGroup<'_>> {
        self.groups_where(|_| true)
    }

    fn groups_where(&self, f: impl Fn(&GroupData) -> bool) -> Vec<DescribedGroup<'_>> {
        let groups = self.groups.iter().zip(0..).filter(|(data, _)| f(data));

        groups
            .map(|(data, index)| DescribedGroup {
                all: self,
                index,
                data,
            })
            .collect()
    }

    /// The group called `name`.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Group, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let group = Group::start("upgrade", 1);
    ///     group.task("kick").ok();
    /// });
    ///
    /// assert_eq!(described.group("upgrade").tasks().len(), 1);
    /// ```
    #[track_caller]
    pub fn group(&self, name: impl fmt::Display) -> DescribedGroup<'_> {
        let name = text(name);
        let mut groups = self.groups();
        groups.retain(|g| g.name() == name);
        self.only(groups, format_args!("group `{name}`"))
    }

    /// The tasks of every group, in the order they were started.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::skip("signing", "no key");
    ///     fanfare::skip("publishing", "not public");
    /// });
    ///
    /// assert_eq!(described.tasks()[1].name(), "publishing");
    /// ```
    pub fn tasks(&self) -> Vec<DescribedNode<'_>> {
        self.nodes_where(|data| data.parent.is_none())
    }

    /// The task called `name`, in any group.
    ///
    /// A step which was run outside of a task is a task of its own.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`DescribedGroup::task`] if
    /// several groups have a task with that name.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    ///
    /// let (_, described) = testing::record(|_| fanfare::skip("signing", "no key"));
    /// assert_eq!(described.task("signing").outcome(), Outcome::Skipped("no key"));
    /// ```
    #[track_caller]
    pub fn task(&self, name: impl fmt::Display) -> DescribedNode<'_> {
        let name = text(name);
        let mut tasks = self.tasks();
        tasks.retain(|t| t.name() == name);
        self.only(tasks, format_args!("task `{name}`"))
    }

    /// Every warning given with [`warning`](crate::warning()), no matter where.
    ///
    /// Those of tasks and steps come first, in the order these were started.
    /// Warnings which were logged are in [`Described::logs`], and those which are
    /// about something to fix in [`Described::diagnostics`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::warning("no license file");
    /// });
    ///
    /// assert_eq!(described.warnings(), ["no license file"]);
    /// ```
    pub fn warnings(&self) -> Vec<DescribedWarning<'_>> {
        let nodes = self.nodes.iter().flat_map(|n| &n.warnings);

        let outside = self.outside.iter().filter_map(|feedback| match feedback {
            Feedback::Warning(warning) => Some(warning),
            _ => None,
        });

        nodes.chain(outside).map(DescribedWarning::new).collect()
    }

    /// Every hint, no matter where, in the same order as
    /// [`Described::warnings`]. Those of a warning or a diagnostic are only found
    /// there, see [`DescribedWarning::hints`] and [`DescribedDiagnostic::hints`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| fanfare::hint("run `cargo login` first"));
    /// assert_eq!(described.hints(), ["run `cargo login` first"]);
    /// ```
    pub fn hints(&self) -> Vec<&str> {
        let nodes = self.nodes.iter().flat_map(NodeData::hints);

        let outside = self.outside.iter().filter_map(|feedback| match feedback {
            Feedback::Hint(hint) => Some(hint.as_str()),
            _ => None,
        });

        nodes.chain(outside).collect()
    }

    /// Every log event, no matter where, in the order they were logged.
    ///
    /// See the [module](self#log-events) for which ones are seen.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!("updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].message(), "updated");
    /// ```
    pub fn logs(&self) -> Vec<DescribedLog<'_>> {
        self.logs_where(|_| true)
    }

    /// Every diagnostic, no matter where, in the order they were emitted.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, Severity, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::error("unknown key `tiemout`").emit();
    ///     Diagnostic::warning("image has no digest").emit();
    /// });
    ///
    /// let mut errors = described.diagnostics();
    /// errors.retain(|d| d.severity() == Severity::Error);
    /// assert_eq!(errors.len(), 1);
    /// ```
    pub fn diagnostics(&self) -> Vec<DescribedDiagnostic<'_>> {
        self.diagnostics_where(|_| true)
    }

    /// Every question the user was asked, no matter where, in order.
    ///
    /// One which was asked again since the answer made no sense is only there
    /// once. Answers are not recorded, since they can be secret.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Confirm, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Confirm::new("delete 14 images?", "pass `--yes` to agree to it").ask()
    /// });
    ///
    /// assert_eq!(described.questions(), ["delete 14 images?"]);
    /// ```
    pub fn questions(&self) -> Vec<&str> {
        self.questions_where(|_| true)
    }

    /// The lists, tables and diffs which were printed, no matter where, in order.
    ///
    /// A diff of a file which didn't change is not one of them, since nothing is
    /// printed for it.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, DescribedResult};
    /// use fanfare::{Diff, List};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diff::created("api.toml", "replicas = 1\n").print();
    ///     List::new(["api", "web"]).print();
    /// });
    ///
    /// let [DescribedResult::Diff(diff), DescribedResult::List(list)] = described.results()[..]
    /// else {
    ///     panic!("expected a diff and a list: {described}");
    /// };
    ///
    /// assert_eq!(diff.path(), "api.toml");
    /// assert_eq!(list.items(), ["api", "web"]);
    /// ```
    pub fn results(&self) -> Vec<DescribedResult<'_>> {
        let printed = self.printed.iter();

        printed
            .map(|printed| match printed {
                Printed::List(list) => DescribedResult::List(DescribedList { list }),
                Printed::Table(table) => DescribedResult::Table(DescribedTable { table }),
                Printed::Diff(diff) => DescribedResult::Diff(DescribedDiff { diff }),
            })
            .collect()
    }

    /// The only list which was printed.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`Described::results`] if there
    /// are several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, testing};
    ///
    /// let (_, described) = testing::record(|_| List::new(["api", "web"]).print());
    /// assert_eq!(described.list().items(), ["api", "web"]);
    /// ```
    #[track_caller]
    pub fn list(&self) -> DescribedList<'_> {
        let found = self
            .results()
            .into_iter()
            .filter_map(|result| match result {
                DescribedResult::List(list) => Some(list),
                _ => None,
            });

        self.only(found.collect(), format_args!("list"))
    }

    /// The only table which was printed.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`Described::results`] if there
    /// are several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Cell, Table, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let mut table = Table::new().column("service").number("image");
    ///     table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
    ///     table.print();
    /// });
    ///
    /// assert_eq!(described.table().rows(), [["api", "31000000"]]);
    /// ```
    #[track_caller]
    pub fn table(&self) -> DescribedTable<'_> {
        let found = self
            .results()
            .into_iter()
            .filter_map(|result| match result {
                DescribedResult::Table(table) => Some(table),
                _ => None,
            });

        self.only(found.collect(), format_args!("table"))
    }

    /// The only diff which was printed.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`Described::results`] if there
    /// are several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diff, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diff::changed("web.toml", "replicas = 2\n", "replicas = 3\n").print();
    /// });
    ///
    /// assert_eq!(described.diff().new_text(), Some("replicas = 3\n"));
    /// ```
    #[track_caller]
    pub fn diff(&self) -> DescribedDiff<'_> {
        let found = self
            .results()
            .into_iter()
            .filter_map(|result| match result {
                DescribedResult::Diff(diff) => Some(diff),
                _ => None,
            });

        self.only(found.collect(), format_args!("diff"))
    }

    fn nodes_where(&self, f: impl Fn(&NodeData) -> bool) -> Vec<DescribedNode<'_>> {
        let nodes = self.nodes.iter().zip(0..).filter(|(data, _)| f(data));

        nodes
            .map(|(data, index)| DescribedNode {
                all: self,
                index,
                data,
            })
            .collect()
    }

    fn logs_where(&self, f: impl Fn(Option<usize>) -> bool) -> Vec<DescribedLog<'_>> {
        let logs = self.logs.iter().filter(|log| f(log.node));
        logs.map(|log| DescribedLog { event: &log.event }).collect()
    }

    fn questions_where(&self, f: impl Fn(Option<usize>) -> bool) -> Vec<&str> {
        let questions = self.questions.iter().filter(|data| f(data.node));
        questions.map(|data| data.question.as_str()).collect()
    }

    fn diagnostics_where(&self, f: impl Fn(Option<usize>) -> bool) -> Vec<DescribedDiagnostic<'_>> {
        let found = self.diagnostics.iter().filter(|data| f(data.node));

        found
            .map(|data| DescribedDiagnostic {
                diagnostic: &data.diagnostic,
            })
            .collect()
    }

    /// The only one of `found`, which is everything that matches `what`.
    #[track_caller]
    #[allow(clippy::panic, reason = "this is how a test fails")]
    fn only<T>(&self, found: Vec<T>, what: fmt::Arguments<'_>) -> T {
        let count = found.len();
        let mut found = found.into_iter();

        match (found.next(), count) {
            (Some(found), 1) => found,
            (None, _) => panic!("there is no {what} in what was described:\n\n{self}"),
            _ => panic!("there are {count} of {what} in what was described:\n\n{self}"),
        }
    }
}

impl fmt::Display for Described {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let logs = self.logs_where(|node| node.is_none());

        let diagnostics = self.diagnostics_where(|node| node.is_none());

        let questions = self.questions_where(|node| node.is_none());

        let has_outside = !self.outside.is_empty()
            || !logs.is_empty()
            || !diagnostics.is_empty()
            || !questions.is_empty();

        if self.groups.is_empty() && !has_outside && self.printed.is_empty() {
            return f.write_str("nothing\n");
        }

        for group in self.groups_where(|data| data.parent.is_none()) {
            write!(f, "{group}")?;
        }

        if has_outside {
            f.write_str("outside of any task\n")?;
        }

        for feedback in &self.outside {
            match feedback {
                Feedback::Activity(activity) => entry(f, "  ", "activity", activity)?,
                Feedback::Progress(progress) => {
                    entry(f, "  ", "progress", &progress_text(progress))?;
                }
                Feedback::Output(output) => {
                    entry(f, "  ", "output", &String::from_utf8_lossy(output))?;
                }
                Feedback::Warning(warning) => DescribedWarning::new(warning).write(f, "  ")?,
                Feedback::Hint(hint) => entry(f, "  ", "hint", hint)?,
                Feedback::Result(result) => entry(f, "  ", "result", result)?,
                Feedback::Interrupted(..) => {}
            }
        }

        for question in questions {
            entry(f, "  ", "question", question)?;
        }

        for diagnostic in diagnostics {
            diagnostic.write(f, "  ")?;
        }

        for log in logs {
            entry(f, "  ", "log", &text(log))?;
        }

        if !self.printed.is_empty() {
            f.write_str("results\n")?;
        }

        for result in self.results() {
            result.write(f, "  ")?;
        }

        Ok(())
    }
}

/// A group which was described, see [`Described::group`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::{self, Outcome};
/// use fanfare::Group;
///
/// let (_, described) = testing::record(|_| {
///     let group = Group::start("upgrade", 2);
///     group.task("kick").ok();
/// });
///
/// let group = described.group("upgrade");
/// assert_eq!(group.total(), Some(2));
/// assert_eq!(group.task("kick").outcome(), Outcome::Ok);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedGroup<'a> {
    all: &'a Described,
    index: usize,
    data: &'a GroupData,
}

impl<'a> DescribedGroup<'a> {
    /// What it was called.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Group, testing};
    ///
    /// let (_, described) = testing::record(|_| drop(Group::start("upgrade", None)));
    /// assert_eq!(described.groups()[0].name(), "upgrade");
    /// ```
    pub fn name(&self) -> &'a str {
        &self.data.name
    }

    /// How many tasks it was said to have, which can differ from how many were
    /// started.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Group, testing};
    ///
    /// let (_, described) = testing::record(|_| drop(Group::start("upgrade", 12)));
    /// assert_eq!(described.group("upgrade").total(), Some(12));
    /// ```
    pub fn total(&self) -> Option<u64> {
        self.data.total
    }

    /// Its tasks, in the order they were started.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Group, testing};
    ///
    /// let (_, described) = testing::record(|_| drop(Group::start("upgrade", 12)));
    /// assert!(described.group("upgrade").tasks().is_empty());
    /// ```
    pub fn tasks(&self) -> Vec<DescribedNode<'a>> {
        let index = Some(self.index);

        self.all.nodes_where(|data| data.group == index)
    }

    /// Its task called `name`.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    /// use fanfare::Group;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     for name in ["test", "clippy"] {
    ///         let group = Group::start(name, 1);
    ///         group.task("kick").ok();
    ///     }
    /// });
    ///
    /// let task = described.group("clippy").task("kick");
    /// assert_eq!(task.outcome(), Outcome::Ok);
    /// ```
    #[track_caller]
    pub fn task(&self, name: impl fmt::Display) -> DescribedNode<'a> {
        let name = text(name);
        let mut tasks = self.tasks();
        tasks.retain(|t| t.name() == name);

        self.all.only(
            tasks,
            format_args!("task `{name}` of group `{}`", self.name()),
        )
    }
}

impl DescribedGroup<'_> {
    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        write!(f, "{indent}group ")?;
        line(f, self.name())?;

        if let Some(total) = self.total() {
            write!(f, " (of {total})")?;
        }

        f.write_char('\n')?;
        let indent = &format!("{indent}  ");

        for task in self.tasks() {
            task.write(f, indent)?;
        }

        Ok(())
    }
}

impl fmt::Display for DescribedGroup<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, "")
    }
}

/// A task or step which was described, see [`Described::task`] and
/// [`DescribedNode::step`].
///
/// What was said about a step is not repeated for what it is a part of.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::testing::{self, Outcome};
///
/// let (_, described) = testing::record(|_| {
///     fanfare::step("upgrading", || {
///         fanfare::step("fetching", || {
///             fanfare::result("3 crates");
///             io::Result::Ok(())
///         })?;
///
///         Err::<(), _>(io::Error::other("out of paper"))
///     })
/// });
///
/// let task = described.task("upgrading");
/// assert_eq!(task.outcome(), Outcome::Failed);
/// assert_eq!(task.error(), Some("out of paper"));
/// assert_eq!(task.result(), None);
/// assert_eq!(task.step("fetching").result(), Some("3 crates"));
/// ```
#[derive(Clone, Copy)]
pub struct DescribedNode<'a> {
    all: &'a Described,
    index: usize,
    data: &'a NodeData,
}

impl<'a> DescribedNode<'a> {
    /// What it was called.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| fanfare::skip("signing", "no key"));
    /// assert_eq!(described.tasks()[0].name(), "signing");
    /// ```
    pub fn name(&self) -> &'a str {
        &self.data.name
    }

    /// How it ended.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    ///
    /// let (_, described) = testing::record(|_| fanfare::skip("signing", "no key"));
    /// assert_eq!(described.task("signing").outcome(), Outcome::Skipped("no key"));
    /// ```
    pub fn outcome(&self) -> Outcome<'a> {
        match &self.data.outcome {
            model::Outcome::Ok => Outcome::Ok,
            model::Outcome::Failed(..) => Outcome::Failed,
            model::Outcome::Skipped { reason } => Outcome::Skipped(reason),
            model::Outcome::Cancelled => Outcome::Cancelled,
        }
    }

    /// Whether it did nothing, since it had steps and all of them were skipped. It
    /// did something if it has a result or a diagnostic was emitted.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing::{self, Outcome};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("kick", || {
    ///         fanfare::skip("publishing", "not public");
    ///         io::Result::Ok(())
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("kick").outcome(), Outcome::Ok);
    /// assert!(described.task("kick").only_skipped());
    /// ```
    pub fn only_skipped(&self) -> bool {
        self.data.only_skipped
    }

    /// The message of the error it failed with.
    ///
    /// This is `None` if it didn't fail, or if it did without saying why, as
    /// with [`Step::fail`](crate::Step::fail) or an error which was [already
    /// shown](crate::Report::already_shown).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("printing", || Err::<(), _>(io::Error::other("out of paper")))
    /// });
    ///
    /// assert_eq!(described.task("printing").error(), Some("out of paper"));
    /// ```
    pub fn error(&self) -> Option<&'a str> {
        Some(&self.data.failure()?.message)
    }

    /// The causes of the error it failed with, outermost first.
    ///
    /// # Examples
    ///
    /// ```
    /// use anyhow::anyhow;
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let error = anyhow!("out of paper").context("Printing report");
    ///     fanfare::step("printing", || Err::<(), _>(error))
    /// });
    ///
    /// assert_eq!(described.task("printing").causes(), ["out of paper"]);
    /// ```
    pub fn causes(&self) -> Vec<&'a str> {
        let causes = self.data.failure().into_iter().flat_map(|f| &f.causes);
        causes.map(String::as_str).collect()
    }

    /// What came out of it, the last time it was said.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("formatting", || {
    ///         fanfare::result("3 files changed");
    ///         io::Result::Ok(())
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("formatting").result(), Some("3 files changed"));
    /// ```
    pub fn result(&self) -> Option<&'a str> {
        self.data.result.as_deref()
    }

    /// The warnings given in it, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("checking", || {
    ///         fanfare::warning("no license file");
    ///         io::Result::Ok(())
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("checking").warnings(), ["no license file"]);
    /// ```
    pub fn warnings(&self) -> Vec<DescribedWarning<'a>> {
        let warnings = self.data.warnings.iter();
        warnings.map(DescribedWarning::new).collect()
    }

    /// The hints given in it, followed by those about the error it failed with.
    /// Those of a warning are in [`DescribedWarning::hints`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Step, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let step = Step::start("publishing");
    ///     step.hint("run `cargo login` first");
    ///     step.fail();
    /// });
    ///
    /// assert_eq!(described.task("publishing").hints(), ["run `cargo login` first"]);
    /// ```
    pub fn hints(&self) -> Vec<&'a str> {
        self.data.hints().collect()
    }

    /// What was found in it, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("checking", || {
    ///         Diagnostic::error("unknown key `tiemout`").rule("unknown-key").emit();
    ///         io::Result::Ok(())
    ///     })
    /// });
    ///
    /// let found = described.task("checking").diagnostics();
    /// assert_eq!(found[0].rule(), Some("unknown-key"));
    /// ```
    pub fn diagnostics(&self) -> Vec<DescribedDiagnostic<'a>> {
        let index = Some(self.index);
        self.all.diagnostics_where(|node| node == index)
    }

    /// What the user was asked in it, in order. See [`Described::questions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Input;
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new().answer("which version?", "1.8.3");
    ///
    /// let (_, described) = recorder.record(|_| {
    ///     fanfare::step("releasing", || {
    ///         Input::new("which version?", "pass `--version`").ask()
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("releasing").questions(), ["which version?"]);
    /// ```
    pub fn questions(&self) -> Vec<&'a str> {
        let index = Some(self.index);
        self.all.questions_where(|node| node == index)
    }

    /// What it was on the last time it was said.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Step, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let step = Step::start("compiling");
    ///     step.activity("lib.rs");
    ///     step.activity("main.rs");
    ///     step.ok();
    /// });
    ///
    /// assert_eq!(described.task("compiling").activity(), Some("main.rs"));
    /// ```
    pub fn activity(&self) -> Option<&'a str> {
        self.data.activity.as_deref()
    }

    /// How many items or bytes were done and out of how many, the last time it
    /// was said.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Step, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let step = Step::start("copying");
    ///     step.progress(1, 2);
    ///     step.progress(2, 2);
    ///     step.ok();
    /// });
    ///
    /// assert_eq!(described.task("copying").progress(), Some((2, Some(2))));
    /// ```
    pub fn progress(&self) -> Option<(u64, Option<u64>)> {
        let progress = self.data.progress?;
        Some((progress.done, progress.total))
    }

    /// Everything programs printed in it, as it was passed on.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Step, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let step = Step::start("testing");
    ///     step.output("running 3 tests\n");
    ///     step.ok();
    /// });
    ///
    /// assert_eq!(described.task("testing").output(), b"running 3 tests\n");
    /// ```
    pub fn output(&self) -> &'a [u8] {
        &self.data.output
    }

    /// What was logged in it, in order.
    ///
    /// See the [module](self#log-events) for which events are seen.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    ///
    /// tracing::subscriber::with_default(subscriber, || {
    ///     let step = recorder.step("updating");
    ///     step.span().in_scope(|| tracing::info!("updated"));
    ///     step.ok();
    /// });
    ///
    /// let described = recorder.end();
    /// assert_eq!(described.task("updating").logs()[0].message(), "updated");
    /// ```
    pub fn logs(&self) -> Vec<DescribedLog<'a>> {
        let index = Some(self.index);
        self.all.logs_where(|node| node == index)
    }

    /// The steps right below it, in the order they were started. The tasks of a
    /// group which was started in it are in [`DescribedNode::groups`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| fanfare::skip("signing", "no key"));
    /// assert!(described.task("signing").steps().is_empty());
    /// ```
    pub fn steps(&self) -> Vec<DescribedNode<'a>> {
        let index = Some(self.index);
        self.all.nodes_where(|data| data.parent == index)
    }

    /// The step right below it called `name`.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`DescribedNode::steps`] for
    /// steps with the same name, such as when something is tried again.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    /// use fanfare::Group;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let group = Group::start("ci", 1);
    ///     let task = group.task("repos/a");
    ///     task.step("cargo build").step("linking").ok();
    ///     task.ok();
    /// });
    ///
    /// let step = described.task("repos/a").step("cargo build");
    /// assert_eq!(step.outcome(), Outcome::Cancelled);
    /// assert_eq!(step.step("linking").outcome(), Outcome::Ok);
    /// ```
    #[track_caller]
    pub fn step(&self, name: impl fmt::Display) -> DescribedNode<'a> {
        let name = text(name);
        let mut steps = self.steps();
        steps.retain(|s| s.name() == name);

        self.all.only(
            steps,
            format_args!("step `{name}` of {} `{}`", self.kind(), self.name()),
        )
    }

    /// The groups which were started right in it, in order, such as by a
    /// [`Parallel`](crate::Parallel).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::{Parallel, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::step("building", || {
    ///         let images = Parallel::new("images");
    ///         images.run([("api", 1), ("web", 2)], |_, _| io::Result::Ok(())).into_result()
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("building").groups().len(), 1);
    /// ```
    pub fn groups(&self) -> Vec<DescribedGroup<'a>> {
        let index = Some(self.index);
        self.all.groups_where(|data| data.parent == index)
    }

    /// The group called `name` which was started right in it.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    /// use fanfare::{Group, Step};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let step = Step::start("building");
    ///     step.group("images", 2).task("api").ok();
    ///     step.ok();
    /// });
    ///
    /// let images = described.task("building").group("images");
    /// assert_eq!(images.task("api").outcome(), Outcome::Ok);
    /// ```
    #[track_caller]
    pub fn group(&self, name: impl fmt::Display) -> DescribedGroup<'a> {
        let name = text(name);
        let mut groups = self.groups();
        groups.retain(|g| g.name() == name);

        self.all.only(
            groups,
            format_args!("group `{name}` of {} `{}`", self.kind(), self.name()),
        )
    }

    /// Whether it is a [`Watch`] which said where it can be reached, or that it
    /// waits for changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Watch, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let watch = Watch::start("watch");
    ///     watch.waiting();
    ///     watch.ok();
    /// });
    ///
    /// assert!(described.task("watch").is_up());
    /// ```
    ///
    /// [`Watch`]: crate::Watch
    pub fn is_up(&self) -> bool {
        matches!(&self.data.kind, Kind::Watch(watch) if watch.is_up())
    }

    /// Where a [`Watch`] can be reached, each address once.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Watch, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let watch = Watch::start("serve");
    ///     watch.serving("http://127.0.0.1:8080");
    ///     watch.ok();
    /// });
    ///
    /// assert_eq!(described.task("serve").addresses(), ["http://127.0.0.1:8080"]);
    /// ```
    ///
    /// [`Watch`]: crate::Watch
    pub fn addresses(&self) -> Vec<&'a str> {
        match &self.data.kind {
            Kind::Watch(watch) => watch.addresses.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }

    /// The builds of a [`Watch`], in the order they were started.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    /// use fanfare::Watch;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let watch = Watch::start("serve");
    ///     watch.build("build").ok();
    ///     watch.rebuild("build", "quill.toml changed").fail();
    ///     watch.ok();
    /// });
    ///
    /// let builds = described.task("serve").builds();
    /// assert_eq!(builds[0].outcome(), Outcome::Ok);
    /// assert_eq!(builds[1].outcome(), Outcome::Failed);
    /// ```
    ///
    /// [`Watch`]: crate::Watch
    pub fn builds(&self) -> Vec<DescribedNode<'a>> {
        let mut steps = self.steps();
        steps.retain(|step| matches!(step.data.kind, Kind::Build { .. }));
        steps
    }

    /// Why a build was started, see [`Watch::rebuild`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Watch, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let watch = Watch::start("serve");
    ///     watch.rebuild("build", "quill.toml changed").ok();
    ///     watch.ok();
    /// });
    ///
    /// let builds = described.task("serve").builds();
    /// assert_eq!(builds[0].trigger(), Some("quill.toml changed"));
    /// ```
    ///
    /// [`Watch::rebuild`]: crate::Watch::rebuild
    pub fn trigger(&self) -> Option<&'a str> {
        match &self.data.kind {
            Kind::Build { trigger } => trigger.as_deref(),
            _ => None,
        }
    }

    fn kind(&self) -> &'static str {
        match self.data.parent {
            Some(..) => "step",
            None => "task",
        }
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        write!(f, "{indent}{} ", self.kind())?;
        line(f, self.name())?;

        match self.outcome() {
            Outcome::Ok => f.write_str(": ok\n")?,
            Outcome::Failed => f.write_str(": failed\n")?,
            Outcome::Cancelled => f.write_str(": cancelled\n")?,
            Outcome::Skipped(reason) => {
                f.write_str(": skipped, ")?;
                line(f, reason)?;
                f.write_char('\n')?;
            }
        }

        let indent = &format!("{indent}  ");

        if self.is_up() {
            match self.addresses()[..] {
                [] => writeln!(f, "{indent}waiting for changes")?,
                ref addresses => {
                    for address in addresses {
                        entry(f, indent, "serving", address)?;
                    }
                }
            }
        }

        if let Some(trigger) = self.trigger() {
            entry(f, indent, "trigger", trigger)?;
        }

        if let Some(error) = self.error() {
            entry(f, indent, "error", error)?;
        }

        for cause in self.causes() {
            entry(f, indent, "cause", cause)?;
        }

        if let Some(result) = self.result() {
            entry(f, indent, "result", result)?;
        }

        for warning in self.warnings() {
            warning.write(f, indent)?;
        }

        for hint in self.hints() {
            entry(f, indent, "hint", hint)?;
        }

        for question in self.questions() {
            entry(f, indent, "question", question)?;
        }

        for diagnostic in self.diagnostics() {
            diagnostic.write(f, indent)?;
        }

        if let Some(activity) = self.activity() {
            entry(f, indent, "activity", activity)?;
        }

        if let Some(progress) = &self.data.progress {
            entry(f, indent, "progress", &progress_text(progress))?;
        }

        if !self.output().is_empty() {
            entry(f, indent, "output", &String::from_utf8_lossy(self.output()))?;
        }

        for log in self.logs() {
            entry(f, indent, "log", &text(log))?;
        }

        for step in self.steps() {
            step.write(f, indent)?;
        }

        for group in self.groups() {
            group.write(f, indent)?;
        }

        Ok(())
    }
}

impl fmt::Display for DescribedNode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, "")
    }
}

/// How a task or step ended, see [`DescribedNode::outcome`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::{self, Outcome};
///
/// let (_, described) = testing::record(|_| fanfare::skip("signing", "no key"));
///
/// let Outcome::Skipped(reason) = described.task("signing").outcome() else {
///     panic!("it was signed: {described}");
/// };
///
/// assert!(reason.contains("key"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<'a> {
    /// It went well.
    Ok,
    /// It failed, see [`DescribedNode::error`] for why.
    Failed,
    /// It was not run, or [turned out to not be needed](crate::skip_task()), for
    /// this reason.
    Skipped(&'a str),
    /// It was stopped before it was done.
    Cancelled,
}

/// A warning, see [`Described::warnings`].
///
/// It can be compared with a string, which is then its message.
///
/// # Examples
///
/// ```
/// use fanfare::testing;
///
/// let (_, described) = testing::record(|_| {
///     fanfare::warning("not logged in").hint("run `cargo login` first");
/// });
///
/// assert_eq!(described.warnings(), ["not logged in"]);
/// assert_eq!(described.warnings()[0].hints(), ["run `cargo login` first"]);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedWarning<'a> {
    warning: &'a model::Warning,
}

impl<'a> DescribedWarning<'a> {
    fn new(warning: &'a model::Warning) -> Self {
        Self { warning }
    }

    /// What it warns about.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::warning("not logged in");
    /// });
    ///
    /// assert!(described.warnings()[0].message().contains("logged in"));
    /// ```
    pub fn message(&self) -> &'a str {
        &self.warning.message
    }

    /// Its hints, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|_| {
    ///     fanfare::warning("not logged in").hint("run `cargo login` first");
    /// });
    ///
    /// assert_eq!(described.warnings()[0].hints(), ["run `cargo login` first"]);
    /// ```
    pub fn hints(&self) -> Vec<&'a str> {
        self.warning.hints.iter().map(String::as_str).collect()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        entry(f, indent, "warning", self.message())?;
        let indent = &format!("{indent}  ");

        for hint in self.hints() {
            entry(f, indent, "hint", hint)?;
        }

        Ok(())
    }
}

impl PartialEq<&str> for DescribedWarning<'_> {
    fn eq(&self, other: &&str) -> bool {
        self.message() == *other
    }
}

impl fmt::Display for DescribedWarning<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, "")
    }
}

/// A finding, see [`Described::diagnostics`].
///
/// # Examples
///
/// ```
/// use fanfare::{Diagnostic, Severity, testing};
///
/// let (_, described) = testing::record(|_| {
///     Diagnostic::error("unknown key `tiemout`")
///         .rule("unknown-key")
///         .file("web.toml")
///         .line(14)
///         .hint("did you mean `timeout`?")
///         .emit();
/// });
///
/// let found = described.diagnostics()[0];
/// assert_eq!(found.severity(), Severity::Error);
/// assert_eq!(found.rule(), Some("unknown-key"));
/// assert_eq!((found.file(), found.line()), (Some("web.toml"), Some(14)));
/// assert_eq!(found.hints(), ["did you mean `timeout`?"]);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedDiagnostic<'a> {
    diagnostic: &'a Diagnostic,
}

impl<'a> DescribedDiagnostic<'a> {
    /// How bad it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, Severity, testing};
    ///
    /// let (_, described) = testing::record(|_| Diagnostic::warning("no digest").emit());
    /// assert_eq!(described.diagnostics()[0].severity(), Severity::Warning);
    /// ```
    pub fn severity(&self) -> Severity {
        self.diagnostic.severity
    }

    /// What was found.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| Diagnostic::warning("no digest").emit());
    /// assert_eq!(described.diagnostics()[0].message(), "no digest");
    /// ```
    pub fn message(&self) -> &'a str {
        &self.diagnostic.message
    }

    /// The name of the rule which found it.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| Diagnostic::warning("no digest").emit());
    /// assert_eq!(described.diagnostics()[0].rule(), None);
    /// ```
    pub fn rule(&self) -> Option<&'a str> {
        self.diagnostic.rule.as_deref()
    }

    /// The file it is in.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::warning("no digest").file("api.toml").emit();
    /// });
    ///
    /// assert_eq!(described.diagnostics()[0].file(), Some("api.toml"));
    /// ```
    pub fn file(&self) -> Option<&'a str> {
        self.diagnostic.file.as_deref()
    }

    /// The line it is on.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::warning("no digest").file("api.toml").line(3).emit();
    /// });
    ///
    /// assert_eq!(described.diagnostics()[0].line(), Some(3));
    /// ```
    pub fn line(&self) -> Option<usize> {
        self.diagnostic.line
    }

    /// The column it starts at.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::warning("no digest").file("api.toml").line(3).column(12).emit();
    /// });
    ///
    /// assert_eq!(described.diagnostics()[0].column(), Some(12));
    /// ```
    pub fn column(&self) -> Option<usize> {
        self.diagnostic.column
    }

    /// Its notes, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::warning("no digest").note("it changes often").emit();
    /// });
    ///
    /// assert_eq!(described.diagnostics()[0].notes(), ["it changes often"]);
    /// ```
    pub fn notes(&self) -> Vec<&'a str> {
        self.diagnostic.notes.iter().map(String::as_str).collect()
    }

    /// Its hints, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     Diagnostic::warning("no digest").hint("run `ship pin api`").emit();
    /// });
    ///
    /// assert_eq!(described.diagnostics()[0].hints(), ["run `ship pin api`"]);
    /// ```
    pub fn hints(&self) -> Vec<&'a str> {
        self.diagnostic.hints.iter().map(String::as_str).collect()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        let label = match self.severity() {
            Severity::Error => "found error",
            Severity::Warning => "found warning",
        };

        entry(f, indent, label, self.message())?;
        let indent = &format!("{indent}  ");

        if let Some(rule) = self.rule() {
            entry(f, indent, "rule", rule)?;
        }

        if let Some(location) = self.diagnostic.location() {
            entry(f, indent, "at", &location)?;
        }

        for note in self.notes() {
            entry(f, indent, "note", note)?;
        }

        for hint in self.hints() {
            entry(f, indent, "hint", hint)?;
        }

        Ok(())
    }
}

impl fmt::Display for DescribedDiagnostic<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, "")
    }
}

/// A log event, see [`Described::logs`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use tracing::Level;
/// use tracing_subscriber::prelude::*;
///
/// let recorder = Recorder::new();
/// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
///
/// tracing::subscriber::with_default(subscriber, || {
///     tracing::warn!(target: "app::index", crates = 3, "index is old");
/// });
///
/// let described = recorder.end();
/// let log = described.logs()[0];
/// assert_eq!(log.level(), Level::WARN);
/// assert_eq!(log.target(), "app::index");
/// assert_eq!(log.message(), "index is old");
/// assert_eq!(log.field("crates"), Some("3"));
/// ```
#[derive(Clone, Copy)]
pub struct DescribedLog<'a> {
    event: &'a LogEvent,
}

impl<'a> DescribedLog<'a> {
    /// How important it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing::Level;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::debug!("updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].level(), Level::DEBUG);
    /// ```
    pub fn level(&self) -> tracing_core::Level {
        match self.event.level {
            Level::Trace => tracing_core::Level::TRACE,
            Level::Debug => tracing_core::Level::DEBUG,
            Level::Info => tracing_core::Level::INFO,
            Level::Warn => tracing_core::Level::WARN,
            Level::Error => tracing_core::Level::ERROR,
        }
    }

    /// Where it comes from, which is the path of a module unless it says
    /// otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!(target: "app", "updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].target(), "app");
    /// ```
    pub fn target(&self) -> &'a str {
        &self.event.target
    }

    /// Its message, which is empty if it only has fields.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!("updated {}", "index"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].message(), "updated index");
    /// ```
    pub fn message(&self) -> &'a str {
        &self.event.message
    }

    /// The value of one of its fields, as text. Those of the spans it happened
    /// in are not included.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!(files = 3, "updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].field("files"), Some("3"));
    /// assert_eq!(described.logs()[0].field("crates"), None);
    /// ```
    pub fn field(&self, name: &str) -> Option<&'a str> {
        let field = self.event.fields.iter().find(|f| f.name == name)?;
        Some(&field.value)
    }

    /// The names of the spans it happened in, outermost first. Those from
    /// [`Scope::span`] are not among them.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    ///
    /// tracing::subscriber::with_default(subscriber, || {
    ///     tracing::info_span!("request").in_scope(|| tracing::info!("sent"));
    /// });
    ///
    /// let described = recorder.end();
    ///
    /// assert_eq!(described.logs()[0].spans(), ["request"]);
    /// ```
    pub fn spans(&self) -> Vec<&'a str> {
        self.event.spans.iter().map(|s| s.name.as_str()).collect()
    }
}

impl fmt::Display for DescribedLog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}:", self.level(), self.target())?;

        if !self.message().is_empty() {
            write!(f, " {}", self.message())?;
        }

        for field in &self.event.fields {
            write!(f, " {}={}", field.name, field.value)?;
        }

        for span in self.event.spans.iter().rev() {
            write!(f, " in {}", span.name)?;

            for field in &span.fields {
                write!(f, " {}={}", field.name, field.value)?;
            }
        }

        Ok(())
    }
}

/// What a command was run for, see [`Described::results`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::{self, DescribedResult};
/// use fanfare::List;
///
/// let (_, described) = testing::record(|_| List::new(["api"]).print());
/// assert!(matches!(described.results()[..], [DescribedResult::List(_)]));
/// ```
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum DescribedResult<'a> {
    /// A [`List`].
    List(DescribedList<'a>),
    /// A [`Table`].
    Table(DescribedTable<'a>),
    /// A [`Diff`].
    Diff(DescribedDiff<'a>),
}

impl DescribedResult<'_> {
    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        match self {
            DescribedResult::List(list) => list.write(f, indent),
            DescribedResult::Table(table) => table.write(f, indent),
            DescribedResult::Diff(diff) => diff.write(f, indent),
        }
    }
}

/// A list which was printed, see [`Described::list`].
///
/// # Examples
///
/// ```
/// use fanfare::{List, testing};
///
/// let (_, described) = testing::record(|_| List::new(["api", "web"]).print());
/// assert_eq!(described.list().items().len(), 2);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedList<'a> {
    list: &'a List,
}

impl<'a> DescribedList<'a> {
    /// Its items, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, testing};
    ///
    /// let (_, described) = testing::record(|_| List::new(["api", "web"]).print());
    /// assert_eq!(described.list().items(), ["api", "web"]);
    /// ```
    pub fn items(&self) -> Vec<&'a str> {
        self.list.items().iter().map(String::as_str).collect()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        writeln!(f, "{indent}list")?;

        for item in self.items() {
            write!(f, "{indent}  item: ")?;
            line(f, item)?;
            f.write_char('\n')?;
        }

        Ok(())
    }
}

/// A table which was printed, see [`Described::table`].
///
/// # Examples
///
/// ```
/// use fanfare::{Table, testing};
///
/// let (_, described) = testing::record(|_| {
///     let mut table = Table::new().column("service").number("revision");
///     table.row(["api", "118"]);
///     table.print();
/// });
///
/// let table = described.table();
/// assert_eq!(table.headings(), ["service", "revision"]);
/// assert_eq!(table.rows(), [["api", "118"]]);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedTable<'a> {
    table: &'a Table,
}

impl<'a> DescribedTable<'a> {
    /// The headings of its columns, as the application gave them.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Table, testing};
    ///
    /// let (_, described) = testing::record(|_| Table::new().column("service").print());
    /// assert_eq!(described.table().headings(), ["service"]);
    /// ```
    pub fn headings(&self) -> Vec<&'a str> {
        self.table.headings().collect()
    }

    /// The cells of each row as text, without the headings.
    ///
    /// A size given with [`Cell::bytes`](crate::Cell::bytes) is the number of
    /// bytes. A row only has the cells it was given, which can be fewer or more
    /// than there are columns.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Cell, Table, testing};
    ///
    /// let (_, described) = testing::record(|_| {
    ///     let mut table = Table::new().column("service").number("image");
    ///     table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
    ///     table.row([Cell::from("web"), Cell::bytes(48_200_000)]);
    ///     table.print();
    /// });
    ///
    /// let rows = described.table().rows();
    /// assert_eq!(rows, [["api", "31000000"], ["web", "48200000"]]);
    /// ```
    pub fn rows(&self) -> Vec<Vec<String>> {
        let rows = self.table.rows().iter();
        rows.map(|row| row.iter().map(Cell::value).collect())
            .collect()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        writeln!(f, "{indent}table")?;
        cells(f, indent, "headings", self.headings())?;

        for row in self.rows() {
            cells(f, indent, "row", row.iter().map(String::as_str))?;
        }

        Ok(())
    }
}

/// A diff which was printed, see [`Described::diff`].
///
/// # Examples
///
/// ```
/// use fanfare::{Diff, testing};
///
/// let (_, described) = testing::record(|_| {
///     Diff::created("worker.toml", "replicas = 1\n").print();
/// });
///
/// let diff = described.diff();
/// assert_eq!(diff.path(), "worker.toml");
/// assert_eq!(diff.old_text(), None);
/// assert_eq!(diff.new_text(), Some("replicas = 1\n"));
/// ```
#[derive(Clone, Copy)]
pub struct DescribedDiff<'a> {
    diff: &'a Diff,
}

impl<'a> DescribedDiff<'a> {
    /// The path of the file.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diff, testing};
    ///
    /// let (_, described) = testing::record(|_| Diff::removed("old.toml", "").print());
    /// assert_eq!(described.diff().path(), "old.toml");
    /// ```
    pub fn path(&self) -> &'a str {
        self.diff.path()
    }

    /// All of the text it had before, or `None` if there was no file.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diff, testing};
    ///
    /// let (_, described) = testing::record(|_| Diff::changed("web.toml", "a\n", "b\n").print());
    /// assert_eq!(described.diff().old_text(), Some("a\n"));
    /// ```
    pub fn old_text(&self) -> Option<&'a str> {
        self.diff.old_text()
    }

    /// All of the text it has now, or `None` if the file is gone.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diff, testing};
    ///
    /// let (_, described) = testing::record(|_| Diff::removed("old.toml", "a\n").print());
    /// assert_eq!(described.diff().new_text(), None);
    /// ```
    pub fn new_text(&self) -> Option<&'a str> {
        self.diff.new_text()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        write!(f, "{indent}diff ")?;
        line(f, self.path())?;

        f.write_str(match (self.old_text(), self.new_text()) {
            (None, _) => ": created\n",
            (_, None) => ": removed\n",
            _ => ": changed\n",
        })?;

        for (label, value) in [("old", self.old_text()), ("new", self.new_text())] {
            let Some(value) = value else {
                continue;
            };

            let is_ended = value.is_empty() || value.ends_with('\n');
            let note = if is_ended {
                ""
            } else {
                " (no newline at the end)"
            };
            writeln!(f, "{indent}  {label}{note}:")?;

            // NB: Not `str::lines`, since how a line ends can be what changed.
            for value in value.split_terminator('\n') {
                write!(f, "{indent}    ")?;
                line(f, value)?;
                f.write_char('\n')?;
            }
        }

        Ok(())
    }
}

macro_rules! display_result {
    ($($ty:ident),* $(,)?) => {
        $(
            impl fmt::Display for $ty<'_> {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    self.write(f, "")
                }
            }
        )*
    };
}

display_result!(
    DescribedResult,
    DescribedList,
    DescribedTable,
    DescribedDiff,
);

/// `unwrap` and `assert_eq!` use this, where it is read by somebody as well.
macro_rules! debug_as_display {
    ($($ty:ty),* $(,)?) => {
        $(
            impl fmt::Debug for $ty {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    fmt::Display::fmt(self, f)
                }
            }
        )*
    };
}

debug_as_display!(
    Described,
    DescribedGroup<'_>,
    DescribedNode<'_>,
    DescribedWarning<'_>,
    DescribedDiagnostic<'_>,
    DescribedLog<'_>,
    DescribedResult<'_>,
    DescribedList<'_>,
    DescribedTable<'_>,
    DescribedDiff<'_>,
);

/// Write `value` with its label, below it if it has several lines.
fn entry(f: &mut fmt::Formatter<'_>, indent: &str, label: &str, value: &str) -> fmt::Result {
    write!(f, "{indent}{label}:")?;

    let mut lines = value.lines();

    if let (Some(first), None) = (lines.next(), lines.next()) {
        f.write_char(' ')?;
        line(f, first)?;
        return f.write_char('\n');
    }

    f.write_char('\n')?;

    for value in value.lines() {
        write!(f, "{indent}  ")?;
        line(f, value)?;
        f.write_char('\n')?;
    }

    Ok(())
}

fn cells<'a>(
    f: &mut fmt::Formatter<'_>,
    indent: &str,
    label: &str,
    cells: impl IntoIterator<Item = &'a str>,
) -> fmt::Result {
    write!(f, "{indent}  {label}: ")?;

    for (index, cell) in cells.into_iter().enumerate() {
        if index > 0 {
            f.write_str(" | ")?;
        }

        line(f, cell)?;
    }

    f.write_char('\n')
}

/// Write text so that it stays on its line, and so that escape sequences can be
/// read rather than being followed by a terminal.
fn line(f: &mut fmt::Formatter<'_>, value: &str) -> fmt::Result {
    for c in value.chars() {
        if c.is_control() && c != '\t' {
            write!(f, "{}", c.escape_default())?;
        } else {
            f.write_char(c)?;
        }
    }

    Ok(())
}

fn progress_text(progress: &Progress) -> String {
    let unit = match progress.unit {
        model::Unit::Items => "items",
        model::Unit::Bytes => "bytes",
    };

    match progress.total {
        Some(total) => format!("{} of {total} {unit}", progress.done),
        None => format!("{} {unit}", progress.done),
    }
}

#[cfg(test)]
mod tests {
    use std::future;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::{Pin, pin};
    use std::sync::Barrier;
    use std::task::{Context, Poll, Waker};
    use std::thread;

    use tracing::instrument::WithSubscriber;
    use tracing::subscriber::with_default;
    use tracing::{info, info_span};
    use tracing_subscriber::prelude::*;

    use super::*;
    use crate::{Group, Parallel, Step, Watch};

    fn panic_of(f: impl FnOnce()) -> String {
        let panic = catch_unwind(AssertUnwindSafe(f)).unwrap_err();
        panic.downcast_ref::<String>().unwrap().clone()
    }

    /// As [`record`], along with what is logged.
    fn record_logs<T>(f: impl FnOnce(&Scope) -> T) -> (T, Described) {
        let recorder = Recorder::new();
        let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
        with_default(subscriber, || recorder.record(f))
    }

    fn upgrade() {
        let group = Group::start("upgrade", 3);

        let task = group.task("repos/a");
        task.step("cargo build").skip("nothing changed");
        task.ok();

        let task = group.task("repos/b");
        let step = task.step("cargo build");
        step.output("\x1b[31merror\x1b[0m: no\nfailed\n");
        step.progress(1, 2);
        step.warning("old\nindex");
        step.span().in_scope(|| {
            info_span!("request", id = 7).in_scope(|| info!(target: "app", n = 1, "hi"));
        });
        step.hint("try again");
        step.fail_with(&io::Error::other("exit code 1"));
        drop(task);

        crate::warning("no license file").hint("add one");
    }

    #[test]
    fn failure_shows_everything() {
        let (_, described) = record_logs(|_| upgrade());

        let panic = panic_of(|| {
            described.task("repos/a").step("cargo test");
        });

        let expected = "\
there is no step `cargo test` of task `repos/a` in what was described:

group upgrade (of 3)
  task repos/a: ok
    step cargo build: skipped, nothing changed
  task repos/b: cancelled
    step cargo build: failed
      error: exit code 1
      warning:
        old
        index
      hint: try again
      progress: 1 of 2 items
      output:
        \\u{1b}[31merror\\u{1b}[0m: no
        failed
      log: INFO app: hi n=1 in request id=7
outside of any task
  warning: no license file
    hint: add one
";

        assert_eq!(panic, expected);
    }

    #[test]
    fn nothing_was_described() {
        let ((), described) = record(|_| {});

        let panic = panic_of(|| {
            described.group("upgrade");
        });

        assert_eq!(
            panic,
            "there is no group `upgrade` in what was described:\n\nnothing\n"
        );
    }

    #[test]
    fn failure_shows_diagnostics() {
        let (_, described) = record(|_| {
            let group = Group::start("check", 1);
            let task = group.task("web");

            task.enter(|| {
                Diagnostic::error("unknown key `tiemout`")
                    .rule("unknown-key")
                    .file("web.toml")
                    .line(14)
                    .column(1)
                    .hint("did you mean `timeout`?")
                    .emit();
            });

            let step = task.step("image");
            step.enter(|| Diagnostic::warning("two\nlines").note("a note").emit());
            step.ok();
            task.ok();

            Diagnostic::warning("outside").emit();
        });

        let task = described.task("web");
        assert_eq!(task.diagnostics().len(), 1);
        assert_eq!(task.step("image").diagnostics().len(), 1);
        assert_eq!(described.diagnostics().len(), 3);
        assert!(described.hints().is_empty());
        assert!(described.warnings().is_empty());

        let panic = panic_of(|| {
            described.task("api");
        });

        let expected = "\
there is no task `api` in what was described:

group check (of 1)
  task web: ok
    found error: unknown key `tiemout`
      rule: unknown-key
      at: web.toml:14:1
      hint: did you mean `timeout`?
    step image: ok
      found warning:
        two
        lines
        note: a note
outside of any task
  found warning: outside
";

        assert_eq!(panic, expected);
    }

    #[test]
    fn a_command_which_keeps_running() {
        let (_, described) = record(|_| {
            Watch::start("serve").run(|watch| {
                watch.build("build").run(|_| {
                    crate::result("48 pages");
                    crate::step("rendering", || io::Result::Ok(()))
                })?;

                watch.serving("http://127.0.0.1:8080");
                watch.serving("http://127.0.0.1:8080");
                crate::step("opening a browser", || io::Result::Ok(()))?;
                crate::warning("the backend is down");

                let build = watch.rebuild("build", "quill.toml changed");
                let build = build.run(|_| Err::<(), _>(io::Error::other("no theme")));
                assert!(build.is_err());

                watch.rebuild("build", "a.md changed").skip("not used");
                io::Result::Ok(())
            })
        });

        let task = described.task("serve");
        assert_eq!(task.outcome(), Outcome::Ok);
        assert!(task.is_up());
        assert_eq!(task.warnings(), ["the backend is down"]);
        assert_eq!(task.steps().len(), 4);

        let builds = task.builds();
        let builds = builds.iter().map(|b| (b.trigger(), b.outcome()));

        let expected = [
            (None, Outcome::Ok),
            (Some("quill.toml changed"), Outcome::Failed),
            (Some("a.md changed"), Outcome::Skipped("not used")),
        ];

        assert_eq!(builds.collect::<Vec<_>>(), expected);

        let expected = "\
group serve (of 1)
  task serve: ok
    serving: http://127.0.0.1:8080
    warning: the backend is down
    step build: ok
      result: 48 pages
      step rendering: ok
    step opening a browser: ok
    step build: failed
      trigger: quill.toml changed
      error: no theme
    step build: skipped, not used
      trigger: a.md changed
";

        assert_eq!(described.to_string(), expected);
    }

    #[test]
    fn a_watch_which_is_not_up() {
        let (_, described) = record(|_| {
            _ = Watch::start("serve").run(|watch| {
                watch.build("build").ok();
                Err::<(), _>(io::Error::other("port 8080 is in use"))
            });
        });

        let task = described.task("serve");
        assert!(!task.is_up());
        assert!(task.addresses().is_empty());
        assert_eq!(task.error(), Some("port 8080 is in use"));
    }

    #[test]
    fn threads_find_things() {
        let (_, described) = record(|_| {
            crate::step("checking", || {
                thread::scope(|scope| {
                    scope.spawn(crate::inherit(|| Diagnostic::error("broken").emit()));
                });

                io::Result::Ok(())
            })
        });

        let found = described.task("checking").diagnostics();
        assert_eq!(found[0].message(), "broken");
    }

    fn results() {
        List::new(["api", "two\nlines"]).print();

        let mut table = Table::new().column("service").number("image");
        table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
        table.row(["web"]);
        table.print();

        Diff::changed("same.toml", "a\n", "a\n").print();
        Diff::changed("web.toml", "a\r\nb\n", "a\nb").print();
        Diff::created("new.toml", "").print();
        Diff::removed("old.toml", "a\n").print();
    }

    #[test]
    fn failure_shows_results() {
        let ((), described) = record(|_| results());

        let panic = panic_of(|| {
            described.diff();
        });

        let expected = "\
there are 3 of diff in what was described:

results
  list
    item: api
    item: two\\nlines
  table
    headings: service | image
    row: api | 31000000
    row: web
  diff web.toml: changed
    old:
      a\\r
      b
    new (no newline at the end):
      a
      b
  diff new.toml: created
    new:
  diff old.toml: removed
    old:
      a
";

        assert_eq!(panic, expected);
    }

    #[test]
    fn missing_results() {
        let ((), described) = record(|_| List::new(["api"]).print());
        assert_eq!(described.list().items(), ["api"]);

        let expected = "in what was described:\n\nresults\n  list\n    item: api\n";

        let panic = panic_of(|| {
            described.table();
        });

        assert_eq!(panic, format!("there is no table {expected}"));
    }

    #[test]
    fn results_are_compared() {
        let list =
            |items: &'static [&'static str]| record(|_| List::new(items.iter().copied()).print()).1;

        assert_eq!(list(&["api"]), list(&["api"]));
        assert_ne!(list(&["api"]), list(&["web"]));
        assert_ne!(list(&["api"]), record(|_| {}).1);
    }

    #[test]
    fn results_of_tasks_are_in_order() {
        let (_, described) = record(|_| {
            crate::step("listing", || {
                results();
                io::Result::Ok(())
            })
        });

        let results = described.results();

        assert!(matches!(
            results[..],
            [
                DescribedResult::List(_),
                DescribedResult::Table(_),
                DescribedResult::Diff(_),
                DescribedResult::Diff(_),
                DescribedResult::Diff(_),
            ]
        ));

        assert_eq!(described.table().rows()[1], ["web"]);
    }

    #[test]
    fn same_name_is_ambiguous() {
        let (_, described) = record(|_| {
            let step = Step::start("fetching");
            step.step("try").fail();
            step.step("try").ok();
            step.ok();
        });

        let task = described.task("fetching");

        let panic = panic_of(|| {
            task.step("try");
        });

        assert!(panic.starts_with("there are 2 of step `try` of task `fetching`"));

        let outcomes = task.steps().iter().map(|s| s.outcome()).collect::<Vec<_>>();
        assert_eq!(outcomes, [Outcome::Failed, Outcome::Ok]);
    }

    #[test]
    fn time_and_ids_do_not_matter() {
        let took = |millis| {
            let step = Step::start("fetching").took(Duration::from_millis(millis));
            step.ok();
        };

        assert_eq!(record(|_| took(1)).1, record(|_| took(2)).1);
        assert_ne!(record(|_| took(1)).1, record(|_| {}).1);
    }

    #[test]
    fn warnings_and_hints_are_from_everywhere() {
        let (_, described) = record(|_| upgrade());
        assert_eq!(described.warnings(), ["old\nindex", "no license file"]);
        assert_eq!(described.hints(), ["try again"]);
        assert!(described.task("repos/b").warnings().is_empty());
    }

    #[test]
    fn tests_are_apart() {
        let barrier = Barrier::new(2);

        let run = |name: &'static str| {
            let (_, described) = record_logs(|_| {
                let step = Step::start(name);
                barrier.wait();
                step.enter(|| info!("{name}"));
                barrier.wait();
                step.ok();
            });

            assert_eq!(described.tasks().len(), 1);
            assert_eq!(described.logs().len(), 1);
            assert_eq!(described.task(name).logs()[0].message(), name);
        };

        thread::scope(|scope| {
            scope.spawn(|| run("one"));
            scope.spawn(|| run("two"));
        });
    }

    #[test]
    fn events_are_from_the_span_they_are_in() {
        let (one, two) = (Recorder::new(), Recorder::new());

        let subscriber = tracing_subscriber::registry()
            .with(one.log_layer())
            .with(two.log_layer());

        // It is connected to what there is in the end.
        let one = one.errors(Errors::new());

        with_default(subscriber, || {
            let task = one.step("task");
            let step = task.step("step");
            let other = two.step("other");

            task.span().in_scope(|| {
                info!("in task");
                let _request = info_span!("request").entered();
                let _other = other.span().entered();
                info!("in other");
                let _step = step.span().entered();
                info!("in step");
                one.span().in_scope(|| info!("in neither"));
            });

            info!("without");
        });

        let messages = |logs: Vec<DescribedLog<'_>>| {
            logs.iter()
                .map(|log| (log.message().to_owned(), log.spans().concat()))
                .collect::<Vec<_>>()
        };

        let log = |message: &str, spans: &str| (message.to_owned(), spans.to_owned());

        let (one, two) = (one.end(), two.end());
        assert_eq!(one.logs().len(), 5);
        assert_eq!(two.logs().len(), 5);

        assert_eq!(
            messages(one.task("task").logs()),
            [log("in task", ""), log("in other", "request")]
        );

        let step = one.task("task").step("step");
        assert_eq!(messages(step.logs()), [log("in step", "request")]);

        assert_eq!(
            messages(two.task("other").logs()),
            [
                log("in other", "request"),
                log("in step", "request"),
                log("in neither", "request")
            ]
        );
    }

    #[test]
    fn one_thread_logs_for_many_tasks() {
        let recorder = Recorder::new();
        let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

        with_default(subscriber, || {
            let (a, b) = (recorder.step("a"), recorder.step("b"));
            a.span().in_scope(|| info!("from a"));
            b.span().in_scope(|| info!("from b"));

            let late = a.span();
            a.ok();
            late.in_scope(|| info!("too late"));
        });

        let layer = recorder.log_layer();
        let described = recorder.end();
        assert_eq!(described.task("a").logs()[0].message(), "from a");
        assert_eq!(described.task("b").logs()[0].message(), "from b");
        assert_eq!(described.logs().len(), 3);

        // There is nobody to tell any more.
        with_default(tracing_subscriber::registry().with(layer), || info!("lost"));
    }

    #[test]
    fn threads_take_part() {
        let (handle, described) = record_logs(|_| {
            let step = Step::start("copying");

            step.enter(|| {
                thread::spawn(crate::inherit(|| {
                    crate::warning("from a thread");
                    info!("from a closure");
                }))
                .join()
                .unwrap();
            });

            step.enter(|| {
                let future = crate::inherit_async(async { info!("from a future") });

                thread::spawn(|| {
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(pin!(future).poll(&mut cx).is_ready());
                    info!("not seen");
                })
                .join()
                .unwrap();
            });

            step
        });

        // It outlives the recording.
        handle.warning("too late");
        handle.ok();

        let task = described.task("copying");
        assert_eq!(task.outcome(), Outcome::Cancelled);
        assert_eq!(task.warnings(), ["from a thread"]);

        let logs = described.logs();
        let logs = logs.iter().map(|log| log.message()).collect::<Vec<_>>();
        assert_eq!(logs, ["from a closure", "from a future"]);
        assert_eq!(task.logs().len(), 2);
    }

    #[test]
    fn parallel_tasks_log() {
        let names = ["a", "b", "c"];
        let barrier = Barrier::new(names.len());

        let (_, described) = record_logs(|_| {
            Parallel::new("upgrade").at_once(names.len()).run(
                names.map(|name| (name, name)),
                |_, name| {
                    // Each is on a thread of its own.
                    barrier.wait();
                    info!("{name}");
                    io::Result::Ok(())
                },
            )
        });

        for name in names {
            assert_eq!(described.task(name).logs()[0].message(), name);
        }
    }

    #[test]
    fn futures_are_apart() {
        async fn run(name: &str) -> (io::Result<()>, Described) {
            let recorder = Recorder::new();
            let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

            let recording = recorder.record_async(|_| {
                crate::step_async(name, async {
                    let mut paused = false;

                    future::poll_fn(|_| {
                        if mem::replace(&mut paused, true) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;

                    info!("{name}");
                    crate::result(name);
                    Ok(())
                })
            });

            recording.with_subscriber(subscriber).await
        }

        fn poll<F>(future: Pin<&mut F>) -> Poll<F::Output>
        where
            F: Future,
        {
            future.poll(&mut Context::from_waker(Waker::noop()))
        }

        let mut one = pin!(run("one"));
        let mut two = pin!(run("two"));
        assert!(poll(one.as_mut()).is_pending());
        assert!(poll(two.as_mut()).is_pending());
        assert!(Current::get().is_none());

        for (future, name) in [(one, "one"), (two, "two")] {
            let Poll::Ready((result, described)) = poll(future) else {
                panic!("expected it to be done");
            };

            result.unwrap();
            assert_eq!(described.tasks().len(), 1);
            assert_eq!(described.task(name).result(), Some(name));
            assert_eq!(described.task(name).logs()[0].message(), name);
        }
    }

    #[test]
    fn errors_give_hints() {
        let errors = || Errors::new().on(|_: &io::Error, report| report.hint("look"));

        let (_, described) = Recorder::new().errors(errors()).record(|_| {
            let step = Step::start("reading");
            step.hint("first");
            step.run(|_| Err::<(), _>(io::Error::other("gone")))
        });

        let task = described.task("reading");
        assert_eq!(task.error(), Some("gone"));
        assert_eq!(task.hints(), ["first", "look"]);
        assert_eq!(described.hints(), ["first", "look"]);
    }

    #[test]
    fn an_error_which_is_passed_on_is_there_in_full() {
        let errors = Errors::new().on(|_: &io::Error, report| report.hint("look"));

        let (_, described) = Recorder::new().errors(errors).record(|_| {
            crate::step("outer", || {
                crate::step("inner", || Err::<(), _>(io::Error::other("gone")))
                    .map_err(|error| anyhow::Error::from(error).context("starting"))
            })
        });

        let outer = described.task("outer");
        assert_eq!(outer.error(), Some("starting"));
        assert_eq!(outer.causes(), ["gone"]);
        assert_eq!(outer.hints(), ["look"]);
        assert_eq!(outer.step("inner").error(), Some("gone"));
    }

    #[test]
    fn groups_in_steps() {
        let (_, described) = record_logs(|_| {
            let deploy = Parallel::new("deploy").at_once(1);

            let deployed = deploy.run([("eu", 1), ("us", 2)], |_, n| {
                crate::step("building", || {
                    // Each item is run by a thread of its own.
                    Parallel::new("images")
                        .at_once(2)
                        .run([("api", 1), ("web", 2)], |_, image| {
                            crate::step("pulling", || {
                                tracing::info!("pulled");
                                crate::result(format_args!("{n}/{image}"));
                                io::Result::Ok(())
                            })
                        })
                        .into_result()
                })
            });

            deployed.into_result()
        });

        let deploy = described.group("deploy");
        assert_eq!(deploy.tasks().len(), 2);

        let building = deploy.task("us").step("building");
        assert!(building.steps().is_empty());
        assert_eq!(building.groups().len(), 1);
        assert!(deploy.task("us").groups().is_empty());

        let images = building.group("images");
        assert_eq!(images.total(), Some(2));
        let pulling = images.task("web").step("pulling");
        assert_eq!(pulling.result(), Some("2/2"));
        assert_eq!(pulling.logs().len(), 1);

        assert_eq!(described.groups().len(), 3);
        assert_eq!(described.tasks().len(), 6);

        let (_, described) = record(|_| {
            crate::step("building", || {
                Group::start("images", 1).task("api").ok();
                io::Result::Ok(())
            })
        });

        let message = panic_of(|| {
            _ = described.task("building").group("fonts");
        });

        assert_eq!(
            message,
            "there is no group `fonts` of task `building` in what was described:

group building (of 1)
  task building: ok
    group images (of 1)
      task api: ok
"
        );
    }

    #[test]
    fn recorders_side_by_side() {
        let one = Recorder::new().answer("go on?", "y");
        let two = Recorder::new();

        let first = one.step("first");
        let second = two.step("second");
        first.warning("from one");
        second.warning("from two");
        two.interrupt().set();
        assert!(!one.interrupt().is_set());

        let ask = |_: &Scope| crate::Confirm::new("go on?", "pass `--yes`").ask();
        assert!(first.run(ask).unwrap());
        assert!(second.run(ask).is_err());

        let two = two.end();
        one.step("third").ok();
        let one = one.end();

        assert_eq!(one.tasks().len(), 2);
        assert_eq!(one.task("first").outcome(), Outcome::Ok);
        assert_eq!(one.warnings(), ["from one"]);
        assert_eq!(two.tasks().len(), 1);
        assert_eq!(two.task("second").outcome(), Outcome::Cancelled);
        assert_eq!(two.warnings(), ["from two"]);
        assert!(Current::get().is_none());
    }

    #[test]
    fn threads_report_to_a_recorder() {
        let recorder = Recorder::new();
        let task = recorder.step("copying");

        thread::scope(|threads| {
            for name in ["src", "tests"] {
                let task = &task;

                threads.spawn(move || {
                    let step = task.step(name);
                    step.result(name);
                    step.ok();
                });
            }
        });

        let scope = recorder.clone();
        thread::spawn(move || scope.step("signing").skip("no key"))
            .join()
            .unwrap();

        // It can be ended by another thread too.
        thread::spawn(move || task.ok()).join().unwrap();

        let described = recorder.end();
        assert_eq!(described.tasks().len(), 2);
        let task = described.task("copying");
        assert_eq!(task.outcome(), Outcome::Ok);

        for name in ["src", "tests"] {
            assert_eq!(task.step(name).outcome(), Outcome::Ok);
            assert_eq!(task.step(name).result(), Some(name));
        }

        let task = described.task("signing");
        assert_eq!(task.outcome(), Outcome::Skipped("no key"));
    }

    #[test]
    fn ended_recorder_ignores_the_rest() {
        let recorder = Recorder::new().answer("go on?", "y");
        let scope = recorder.clone();
        let step = recorder.step("copying");

        let described = recorder.end();
        assert_eq!(described.task("copying").outcome(), Outcome::Cancelled);

        step.warning("too late");
        step.ok();
        scope.step("signing").ok();

        let asked = scope.enter(|| crate::Confirm::new("go on?", "pass `--yes`").ask());
        assert!(asked.is_err());
    }

    #[test]
    fn set_up_after_something_was_reported() {
        let recorder = Recorder::new();
        recorder.warning("first");
        let interrupt = recorder.interrupt();

        let recorder = recorder
            .errors(Errors::new().on(|_: &io::Error, report| report.hint("look")))
            .answer("go on?", "y");

        interrupt.set();
        assert!(recorder.interrupt().is_set());

        let read = recorder.step("reading");
        _ = read.run(|_| Err::<(), _>(io::Error::other("gone")));
        let ask = recorder.step("asking");
        assert!(
            ask.run(|_| crate::Confirm::new("go on?", "pass `--yes`").ask())
                .unwrap()
        );

        let described = recorder.end();
        assert_eq!(described.warnings(), ["first"]);
        assert_eq!(described.task("reading").outcome(), Outcome::Cancelled);
        assert_eq!(described.questions(), ["go on?"]);
    }

    #[test]
    fn recordings_nest() {
        let (inner, outer) = record(|_| {
            let ((), inner) = record(|_| crate::skip("inside", "a"));
            crate::skip("outside", "b");
            inner
        });

        assert_eq!(inner.tasks().len(), 1);
        assert_eq!(outer.tasks().len(), 1);
        assert_eq!(outer.task("outside").outcome(), Outcome::Skipped("b"));
    }

    #[test]
    fn errors_after_an_interrupt_cancel() {
        use crate::{Group, Interrupt, Parallel, Step, step};

        let error = || io::Error::other("interrupted");

        let (stopped, described) = record(|_| {
            let all = Step::start("all");
            let failed = Parallel::new("check").run([("api", ())], |_, ()| Err::<(), _>(error()));
            let group = Group::start("deploy", 3);
            let [run, with, by_hand] = ["run", "with", "by hand"].map(|name| group.task(name));

            let stopped = Parallel::new("stop").run([("web", ())], |_, ()| {
                Interrupt::current().set();
                step("uploading", || Err::<(), _>(error()))
            });

            _ = run.run(|_| Err::<(), _>(error()));
            with.fail_with(&error());
            by_hand.fail();
            // The tasks failed before.
            all.fail_with(&failed.into_result().unwrap_err());
            stopped.into_iter().next()
        });

        assert!(matches!(stopped, Some(crate::Outcome::Cancelled(..))));
        let step = described.task("web").step("uploading");
        assert_eq!(step.outcome(), Outcome::Cancelled);

        for (name, outcome) in [
            ("api", Outcome::Failed),
            ("web", Outcome::Cancelled),
            ("run", Outcome::Cancelled),
            ("with", Outcome::Cancelled),
            ("by hand", Outcome::Failed),
            ("all", Outcome::Failed),
        ] {
            assert_eq!(described.task(name).outcome(), outcome, "{name}");
        }
    }

    #[test]
    fn parallel_tells_what_failed_before_an_interrupt() {
        let (outcome, described) = record(|_| {
            let outcomes = crate::Parallel::new("deploy").run([("api", ())], |_, ()| {
                let built = crate::step("building", || Err::<(), _>(io::Error::other("no disk")));
                crate::Interrupt::current().set();
                built
            });

            outcomes.into_iter().next()
        });

        assert!(matches!(outcome, Some(crate::Outcome::Failed(..))));
        assert_eq!(described.task("api").outcome(), Outcome::Failed);
    }
}
