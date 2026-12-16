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
//! terminal. [`Recorder::answer`] answers it instead, and
//! [`Recorder::attended`] has someone there who gives no answer. What was asked is in
//! [`Described::questions`], and a program the terminal is left to with
//! [`Scope::interactive`] is run.
//!
//! # Threads
//!
//! Tests which run at the same time don't see each other. What another thread
//! reports through a [`Scope`] of the recorder is recorded like anything else,
//! and is ignored once the recorder has ended.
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
//! puts in a subscriber of its own. It also says how to record those from `log`.
//! This needs the `tracing01` feature.

#[cfg(feature = "tracing01")]
mod logs;

use std::collections::HashMap;
use std::fmt::{self, Write};
use std::mem;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use crate::describe::{Scope, text};
use crate::diagnostic::{Diagnostic, Severity};
use crate::error::Error;
use crate::log::LogLayer;
use crate::model::record::{self, Record};
use crate::model::state::{EndedProgram, Kind};
use crate::model::{self, Change, Failure, Feedback, Ids, LogEvent, NodeId, Progress, Sink};
use crate::output::{Cell, Data, Diff, List, Meaning, Printed, Table, Text};
use crate::parallel::Interrupt;
use crate::program::{Exit, command_line};
use crate::prompt::Asking;
use crate::report::Errors;

#[cfg(feature = "tracing01")]
pub use self::logs::DescribedLog;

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
            scope: Scope::new(sink),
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
    /// there is none left it fails as it does once the input ends.
    ///
    /// This also makes it [attended](Recorder::attended).
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn delete(scope: &Scope) -> Result<bool, Error> {
    ///     scope.step("deleting").run(|scope| {
    ///         scope.confirm("delete 14 images?", "pass `--yes` to agree to it").ask()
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
        self.attended()
    }

    /// Have someone be there to answer, so that [`Scope::can_ask`] is `true`.
    ///
    /// A question which isn't [answered](Recorder::answer) then fails as it does
    /// once the input ends, and not as it does without a terminal.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    /// assert!(!recorder.can_ask());
    ///
    /// let recorder = recorder.attended();
    /// assert!(recorder.can_ask());
    ///
    /// let error = recorder.confirm("go on?", "pass `--yes`").ask().unwrap_err();
    /// assert_eq!(error.to_string(), "there was no answer");
    /// ```
    pub fn attended(self) -> Self {
        self.state.attended.store(true, Ordering::Relaxed);
        self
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
        let value = f(&self);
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
        let value = f(self.scope.clone()).await;
        (value, self.end())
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
    ids: Ids,
    interrupt: Interrupt,
    /// What is typed for each question, in order.
    answers: Mutex<Vec<(String, String)>>,
    /// Whether someone is there to answer.
    attended: AtomicBool,
    /// What was asked, and the task or step which did.
    questions: Mutex<Vec<(Option<NodeId>, String)>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            record: Mutex::new(Some(Record::default())),
            ids: Ids::default(),
            interrupt: Interrupt::new(),
            answers: Mutex::default(),
            attended: AtomicBool::new(false),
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

    fn ids(&self) -> &Ids {
        &self.state.ids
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

        if self.can_ask() {
            return Err(question.input_ended());
        }

        Err(question.without_terminal())
    }

    fn can_ask(&self) -> bool {
        self.state.attended.load(Ordering::Relaxed)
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
    /// Those which were run outside of any task.
    programs: Vec<ProgramData>,
    logs: Vec<LogData>,
    diagnostics: Vec<DiagnosticData>,
    questions: Vec<QuestionData>,
    printed: Vec<PrintedData>,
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
    programs: Vec<ProgramData>,
    warnings: Vec<model::Warning>,
    notes: Vec<String>,
    hints: Vec<String>,
    result: Option<String>,
}

/// How long it took is left out, so that it makes no difference to whether
/// recordings are the same.
#[derive(Clone, PartialEq)]
struct ProgramData {
    invocation: model::Invocation,
    exit: Option<Exit>,
    output: Vec<u8>,
}

impl ProgramData {
    fn new(ended: EndedProgram) -> Self {
        Self {
            invocation: ended.program.invocation,
            exit: ended.exit,
            output: ended.program.output,
        }
    }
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

#[derive(Clone, PartialEq)]
struct PrintedData {
    node: Option<usize>,
    printed: Printed,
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
                        programs: node.programs.into_iter().map(ProgramData::new).collect(),
                        warnings: node.warnings,
                        notes: node.notes,
                        hints: node.hints,
                        result: node.result,
                    }
                })
                .collect(),
            outside: described.outside,
            programs: described
                .programs
                .into_iter()
                .map(ProgramData::new)
                .collect(),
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
                .filter(|(_, p)| {
                    !matches!(p, Printed::Diff(diff) if diff.old_text() == diff.new_text())
                })
                .map(|(node, printed)| PrintedData {
                    node: node.and_then(|id| nodes.get(&id).copied()),
                    printed,
                })
                .collect(),
        }
    }

    /// Every group, in the order they were started. That includes those which were
    /// started in a task or step, see [`DescribedNode::groups`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.group("upgrade", 12)));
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let group = scope.group("upgrade", 1);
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("signing").skip("no key");
    ///     scope.step("publishing").skip("not public");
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
    /// let (_, described) = testing::record(|scope| scope.step("signing").skip("no key"));
    /// assert_eq!(described.task("signing").outcome(), Outcome::Skipped("no key"));
    /// ```
    #[track_caller]
    pub fn task(&self, name: impl fmt::Display) -> DescribedNode<'_> {
        let name = text(name);
        let mut tasks = self.tasks();
        tasks.retain(|t| t.name() == name);
        self.only(tasks, format_args!("task `{name}`"))
    }

    /// Every warning given with [`Scope::warning`], no matter where.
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.warning("no license file");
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

    /// Every note given with [`Scope::note`], no matter where, in the same order
    /// as [`Described::warnings`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| scope.note("logging into moore"));
    /// assert_eq!(described.notes(), ["logging into moore"]);
    /// ```
    pub fn notes(&self) -> Vec<&str> {
        let nodes = self.nodes.iter().flat_map(|n| &n.notes);

        let outside = self.outside.iter().filter_map(|feedback| match feedback {
            Feedback::Note(note) => Some(note),
            _ => None,
        });

        nodes.chain(outside).map(String::as_str).collect()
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
    /// let (_, described) = testing::record(|scope| scope.hint("run `cargo login` first"));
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

    /// Every program which was run, no matter where.
    ///
    /// Those of tasks and steps come first, in the order these were started and
    /// then in the order they ended. See [`DescribedNode::programs`] for those of
    /// one task or step.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.program("git", ["fetch"]).start().end(Exit::Code(0));
    /// });
    ///
    /// assert_eq!(described.programs()[0].args(), ["fetch"]);
    /// ```
    pub fn programs(&self) -> Vec<DescribedProgram<'_>> {
        let nodes = self.nodes.iter().flat_map(|n| &n.programs);
        nodes
            .chain(&self.programs)
            .map(DescribedProgram::new)
            .collect()
    }

    /// Every diagnostic, no matter where, in the order they were emitted.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Diagnostic, Severity, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::error("unknown key `tiemout`"));
    ///     scope.emit(Diagnostic::warning("image has no digest"));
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.confirm("delete 14 images?", "pass `--yes` to agree to it").ask()
    /// });
    ///
    /// assert_eq!(described.questions(), ["delete 14 images?"]);
    /// ```
    pub fn questions(&self) -> Vec<&str> {
        self.questions_where(|_| true)
    }

    /// The lists, tables, diffs and data which were printed, no matter where, in
    /// order.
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.print(Diff::created("api.toml", "replicas = 1\n"));
    ///     scope.print(List::new(["api", "web"]));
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
        self.results_where(|_| true)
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
    /// let (_, described) = testing::record(|scope| scope.print(List::new(["api", "web"])));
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
    /// let (_, described) = testing::record(|scope| {
    ///     let mut table = Table::new().column("service").number("image");
    ///     table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
    ///     scope.print(table);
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.print(Diff::changed("web.toml", "replicas = 2\n", "replicas = 3\n"));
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

    /// The only [`Data`] which was printed.
    ///
    /// # Panics
    ///
    /// Panics unless there is exactly one. Use [`Described::results`] if there
    /// are several.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Data, testing};
    ///
    /// let (_, described) = testing::record(|scope| scope.print(Data::new("a {}\n")));
    /// assert_eq!(described.data().bytes(), b"a {}\n");
    /// ```
    #[track_caller]
    pub fn data(&self) -> DescribedData<'_> {
        let found = self
            .results()
            .into_iter()
            .filter_map(|result| match result {
                DescribedResult::Data(data) => Some(data),
                _ => None,
            });

        self.only(found.collect(), format_args!("data"))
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

    fn results_where(&self, f: impl Fn(Option<usize>) -> bool) -> Vec<DescribedResult<'_>> {
        let printed = self.printed.iter().filter(|data| f(data.node));

        printed
            .map(|data| match &data.printed {
                Printed::List(list) => DescribedResult::List(DescribedList { list }),
                Printed::Table(table) => DescribedResult::Table(DescribedTable { table }),
                Printed::Diff(diff) => DescribedResult::Diff(DescribedDiff { diff }),
                Printed::Data(data) => DescribedResult::Data(DescribedData { data }),
            })
            .collect()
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
        let mut logs = self.logs.iter().filter(|log| log.node.is_none()).peekable();

        let diagnostics = self.diagnostics_where(|node| node.is_none());

        let questions = self.questions_where(|node| node.is_none());

        let has_outside = !self.outside.is_empty()
            || !self.programs.is_empty()
            || logs.peek().is_some()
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
                Feedback::Note(note) => entry(f, "  ", "note", note)?,
                Feedback::Hint(hint) => entry(f, "  ", "hint", hint)?,
                Feedback::Result(result) => entry(f, "  ", "result", result)?,
                Feedback::ClearActivity | Feedback::ClearProgress | Feedback::Interrupted(..) => {}
            }
        }

        for program in &self.programs {
            DescribedProgram::new(program).write(f, "  ")?;
        }

        for question in questions {
            entry(f, "  ", "question", question)?;
        }

        for diagnostic in diagnostics {
            diagnostic.write(f, "  ")?;
        }

        for log in logs {
            entry(f, "  ", "log", &text(&log.event))?;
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
///
/// let (_, described) = testing::record(|scope| {
///     let group = scope.group("upgrade", 2);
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.group("upgrade", None)));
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.group("upgrade", 12)));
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.group("upgrade", 12)));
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
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     for name in ["test", "clippy"] {
    ///         let group = scope.group(name, 1);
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
/// let (_, described) = testing::record(|scope| {
///     scope.step("upgrading").run(|scope| {
///         scope.step("fetching").run(|scope| {
///             scope.result("3 crates");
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
    /// let (_, described) = testing::record(|scope| scope.step("signing").skip("no key"));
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
    /// let (_, described) = testing::record(|scope| scope.step("signing").skip("no key"));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("kick").run(|scope| {
    ///         scope.step("publishing").skip("not public");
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("printing").run(|_| Err::<(), _>(io::Error::other("out of paper")))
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
    /// let (_, described) = testing::record(|scope| {
    ///     let error = anyhow!("out of paper").context("Printing report");
    ///     scope.step("printing").run(|_| Err::<(), _>(error))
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("formatting").run(|scope| {
    ///         scope.result("3 files changed");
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("checking").run(|scope| {
    ///         scope.warning("no license file");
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

    /// The notes given in it, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("deploying").run(|scope| {
    ///         scope.note("logging into moore");
    ///         io::Result::Ok(())
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("deploying").notes(), ["logging into moore"]);
    /// ```
    pub fn notes(&self) -> Vec<&'a str> {
        self.data.notes.iter().map(String::as_str).collect()
    }

    /// The hints given in it, followed by those about the error it failed with.
    /// Those of a warning are in [`DescribedWarning::hints`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("publishing");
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("checking").run(|scope| {
    ///         scope.emit(Diagnostic::error("unknown key `tiemout`").rule("unknown-key"));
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

    /// What was printed right in it, in order. See [`Described::results`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, DescribedResult};
    /// use fanfare::List;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("listing").run(|scope| {
    ///         scope.print(List::new(["api", "web"]));
    ///         std::io::Result::Ok(())
    ///     })
    /// });
    ///
    /// let [DescribedResult::List(list)] = described.task("listing").results()[..] else {
    ///     panic!("expected a list: {described}");
    /// };
    ///
    /// assert_eq!(list.items(), ["api", "web"]);
    /// ```
    pub fn results(&self) -> Vec<DescribedResult<'a>> {
        let index = Some(self.index);
        self.all.results_where(|node| node == index)
    }

    /// What the user was asked in it, in order. See [`Described::questions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new().answer("which version?", "1.8.3");
    ///
    /// let (_, described) = recorder.record(|scope| {
    ///     scope.step("releasing").run(|scope| {
    ///         scope.input("which version?", "pass `--version`").ask()
    ///     })
    /// });
    ///
    /// assert_eq!(described.task("releasing").questions(), ["which version?"]);
    /// ```
    pub fn questions(&self) -> Vec<&'a str> {
        let index = Some(self.index);
        self.all.questions_where(|node| node == index)
    }

    /// What it was on the last time it was said, unless that was cleared.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("compiling");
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
    /// was said, unless that was cleared.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("copying");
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("testing");
    ///     step.output("running 3 tests\n");
    ///     step.ok();
    /// });
    ///
    /// assert_eq!(described.task("testing").output(), b"running 3 tests\n");
    /// ```
    pub fn output(&self) -> &'a [u8] {
        &self.data.output
    }

    /// The programs it ran, in the order they ended. Those of its steps are
    /// with them.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("building");
    ///     let process = step.program("cargo", ["build"]).start();
    ///     process.output("   Compiling web v0.1.0\n");
    ///     process.end(Exit::Code(0));
    ///     step.ok();
    /// });
    ///
    /// let programs = described.task("building").programs();
    /// assert_eq!(programs[0].program(), "cargo");
    /// assert_eq!(programs[0].exit(), Some(Exit::Code(0)));
    /// ```
    pub fn programs(&self) -> Vec<DescribedProgram<'a>> {
        self.data
            .programs
            .iter()
            .map(DescribedProgram::new)
            .collect()
    }

    /// The steps right below it, in the order they were started. The tasks of a
    /// group which was started in it are in [`DescribedNode::groups`].
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| scope.step("signing").skip("no key"));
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
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let group = scope.group("ci", 1);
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.step("building").run(|scope| {
    ///         let images = scope.parallel("images");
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
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let step = scope.step("building");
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("watch");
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("serve");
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

    /// What a [`Watch`] looks for changes in, each path once.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("serve");
    ///     watch.watching(["docs", "quill.toml"]);
    ///     watch.ok();
    /// });
    ///
    /// assert_eq!(described.task("serve").watched_paths(), ["docs", "quill.toml"]);
    /// ```
    ///
    /// [`Watch`]: crate::Watch
    pub fn watched_paths(&self) -> Vec<&'a str> {
        match &self.data.kind {
            Kind::Watch(watch) => watch.paths.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }

    /// What a [`Watch`] passes on as `(from, to)`, each route once.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("serve");
    ///     watch.forwarding("/api", "http://localhost:3000/api");
    ///     watch.ok();
    /// });
    ///
    /// let routes = described.task("serve").routes();
    /// assert_eq!(routes, [("/api", "http://localhost:3000/api")]);
    /// ```
    ///
    /// [`Watch`]: crate::Watch
    pub fn routes(&self) -> Vec<(&'a str, &'a str)> {
        match &self.data.kind {
            Kind::Watch(watch) => {
                let routes = watch.routes.iter();
                routes.map(|r| (r.from.as_str(), r.to.as_str())).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The builds of a [`Watch`], in the order they were started.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::{self, Outcome};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("serve");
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
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let watch = scope.watch("serve");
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

        if let Kind::Watch(watch) = &self.data.kind {
            for address in &watch.addresses {
                entry(f, indent, "serving", address)?;
            }

            for route in &watch.routes {
                write!(f, "{indent}forwarding: ")?;
                line(f, &route.from)?;
                f.write_str(" to ")?;
                line(f, &route.to)?;
                f.write_char('\n')?;
            }

            for path in &watch.paths {
                entry(f, indent, "watching", path)?;
            }

            if watch.is_up() && watch.is_waiting() {
                writeln!(f, "{indent}waiting for changes")?;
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

        for note in self.notes() {
            entry(f, indent, "note", note)?;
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

        for program in self.programs() {
            program.write(f, indent)?;
        }

        let index = Some(self.index);

        for log in self.all.logs.iter().filter(|log| log.node == index) {
            entry(f, indent, "log", &text(&log.event))?;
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
/// let (_, described) = testing::record(|scope| scope.step("signing").skip("no key"));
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
    /// It was not run, or [turned out to not be needed](Scope::skip_task), for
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
/// let (_, described) = testing::record(|scope| {
///     scope.warning("not logged in").hint("run `cargo login` first");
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.warning("not logged in");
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.warning("not logged in").hint("run `cargo login` first");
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

/// A program which was run, see [`Described::programs`] and
/// [`DescribedNode::programs`].
///
/// # Examples
///
/// ```
/// use fanfare::{Exit, testing};
///
/// let (_, described) = testing::record(|scope| {
///     let process = scope.program("systemctl", ["restart", "web"]).host("moore").start();
///     process.output("restarted\n");
///     process.end(Exit::Code(0));
/// });
///
/// let program = &described.programs()[0];
/// assert_eq!(program.program(), "systemctl");
/// assert_eq!(program.args(), ["restart", "web"]);
/// assert_eq!(program.host(), Some("moore"));
/// assert_eq!(program.exit(), Some(Exit::Code(0)));
/// assert_eq!(program.output(), b"restarted\n");
/// ```
#[derive(Clone, Copy)]
pub struct DescribedProgram<'a> {
    data: &'a ProgramData,
}

impl<'a> DescribedProgram<'a> {
    fn new(data: &'a ProgramData) -> Self {
        Self { data }
    }

    /// The program, as it was given.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.program("make", ["all"]).start()));
    /// assert_eq!(described.programs()[0].program(), "make");
    /// ```
    pub fn program(&self) -> &'a str {
        &self.data.invocation.program
    }

    /// Its arguments, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| drop(scope.program("make", ["all"]).start()));
    /// assert_eq!(described.programs()[0].args(), ["all"]);
    /// ```
    pub fn args(&self) -> Vec<&'a str> {
        self.data
            .invocation
            .args
            .iter()
            .map(String::as_str)
            .collect()
    }

    /// The host it ran on, if that was said.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     drop(scope.program("uptime", None::<&str>).host("moore").start());
    /// });
    ///
    /// assert_eq!(described.programs()[0].host(), Some("moore"));
    /// ```
    pub fn host(&self) -> Option<&'a str> {
        self.data.invocation.host.as_deref()
    }

    /// How it ended, or `None` if that wasn't said, as when it was cancelled.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Exit, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     scope.program("make", ["all"]).start().end(Exit::Code(2));
    ///     drop(scope.program("make", ["install"]).start());
    /// });
    ///
    /// assert_eq!(described.programs()[0].exit(), Some(Exit::Code(2)));
    /// assert_eq!(described.programs()[1].exit(), None);
    /// ```
    pub fn exit(&self) -> Option<Exit> {
        self.data.exit
    }

    /// Everything it printed, as it was passed on.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing;
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let process = scope.program("make", ["all"]).start();
    ///     process.output("make: Nothing to be done for 'all'.\n");
    /// });
    ///
    /// assert!(described.programs()[0].output().starts_with(b"make: Nothing"));
    /// ```
    pub fn output(&self) -> &'a [u8] {
        &self.data.output
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        entry(f, indent, "program", &command_line(&self.data.invocation))?;
        let indent = &format!("{indent}  ");

        if let Some(host) = self.host() {
            entry(f, indent, "host", host)?;
        }

        match self.exit() {
            Some(exit) => entry(f, indent, "exit", &exit.to_string())?,
            None => entry(f, indent, "exit", "not told")?,
        }

        if !self.output().is_empty() {
            entry(f, indent, "output", &String::from_utf8_lossy(self.output()))?;
        }

        Ok(())
    }
}

impl fmt::Display for DescribedProgram<'_> {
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
/// let (_, described) = testing::record(|scope| {
///     let diagnostic = Diagnostic::error("unknown key `tiemout`")
///         .rule("unknown-key")
///         .file("web.toml")
///         .line(14)
///         .hint("did you mean `timeout`?");
///
///     scope.emit(diagnostic);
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
    /// let (_, described) = testing::record(|scope| scope.emit(Diagnostic::warning("no digest")));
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
    /// let (_, described) = testing::record(|scope| scope.emit(Diagnostic::warning("no digest")));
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
    /// let (_, described) = testing::record(|scope| scope.emit(Diagnostic::warning("no digest")));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::warning("no digest").file("api.toml"));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::warning("no digest").file("api.toml").line(3));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::warning("no digest").file("api.toml").line(3).column(12));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::warning("no digest").note("it changes often"));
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
    /// let (_, described) = testing::record(|scope| {
    ///     scope.emit(Diagnostic::warning("no digest").hint("run `ship pin api`"));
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

/// What a command was run for, see [`Described::results`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::{self, DescribedResult};
/// use fanfare::List;
///
/// let (_, described) = testing::record(|scope| scope.print(List::new(["api"])));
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
    /// [`Data`].
    Data(DescribedData<'a>),
}

impl DescribedResult<'_> {
    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        match self {
            DescribedResult::List(list) => list.write(f, indent),
            DescribedResult::Table(table) => table.write(f, indent),
            DescribedResult::Diff(diff) => diff.write(f, indent),
            DescribedResult::Data(data) => data.write(f, indent),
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
/// let (_, described) = testing::record(|scope| scope.print(List::new(["api", "web"])));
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
    /// let (_, described) = testing::record(|scope| scope.print(List::new(["api", "web"])));
    /// assert_eq!(described.list().items(), ["api", "web"]);
    /// ```
    pub fn items(&self) -> Vec<&'a str> {
        self.list.items().iter().map(Text::as_str).collect()
    }

    /// The parts of its items which mean `meaning`, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, Meaning, Text, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let mut list = List::default();
    ///     list.push(Text::new().path("api.toml").plain(": ").added("replicas = 3"));
    ///     scope.print(list);
    /// });
    ///
    /// let list = described.list();
    /// assert_eq!(list.items(), ["api.toml: replicas = 3"]);
    /// assert_eq!(list.marked(Meaning::Path), ["api.toml"]);
    /// ```
    pub fn marked(&self, meaning: Meaning) -> Vec<&'a str> {
        let items = self.list.items().iter();
        items.flat_map(|item| item.marked(meaning)).collect()
    }

    /// The parts of its items which link somewhere, with where they link to, in
    /// order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{List, Text, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let mut list = List::default();
    ///     list.push(Text::new().link("guide.pdf", "file:///docs/guide.pdf"));
    ///     scope.print(list);
    /// });
    ///
    /// let links = described.list().links();
    /// assert_eq!(links, [("guide.pdf", "file:///docs/guide.pdf")]);
    /// ```
    pub fn links(&self) -> Vec<(&'a str, &'a str)> {
        let items = self.list.items().iter();
        items.flat_map(Text::linked).collect()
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

/// [`Data`] which was printed, see [`Described::data`].
///
/// # Examples
///
/// ```
/// use fanfare::{Data, testing};
///
/// let (_, described) = testing::record(|scope| scope.print(Data::new("a {}\n")));
/// assert_eq!(described.data().bytes().len(), 5);
/// ```
#[derive(Clone, Copy)]
pub struct DescribedData<'a> {
    data: &'a Data,
}

impl<'a> DescribedData<'a> {
    /// Its bytes, as they are written.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Data, testing};
    ///
    /// let (_, described) = testing::record(|scope| scope.print(Data::new("a\tb")));
    /// assert_eq!(described.data().bytes(), b"a\tb");
    /// ```
    pub fn bytes(&self) -> &'a [u8] {
        self.data.bytes()
    }

    fn write(&self, f: &mut fmt::Formatter<'_>, indent: &str) -> fmt::Result {
        let value = String::from_utf8_lossy(self.bytes());
        text_block(f, format_args!("{indent}"), "data", &value)
    }
}

/// A table which was printed, see [`Described::table`].
///
/// # Examples
///
/// ```
/// use fanfare::{Table, testing};
///
/// let (_, described) = testing::record(|scope| {
///     let mut table = Table::new().column("service").number("revision");
///     table.row(["api", "118"]);
///     scope.print(table);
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
    /// let (_, described) = testing::record(|scope| scope.print(Table::new().column("service")));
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
    /// let (_, described) = testing::record(|scope| {
    ///     let mut table = Table::new().column("service").number("image");
    ///     table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
    ///     table.row([Cell::from("web"), Cell::bytes(48_200_000)]);
    ///     scope.print(table);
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

    /// The parts of its cells which mean `meaning`, row by row.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Cell, Meaning, Table, Text, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let mut table = Table::new().column("crate").column("version");
    ///     table.row([Cell::from("serde"), Cell::from(Text::new().added("1.0.228"))]);
    ///     scope.print(table);
    /// });
    ///
    /// assert_eq!(described.table().marked(Meaning::Added), ["1.0.228"]);
    /// ```
    pub fn marked(&self, meaning: Meaning) -> Vec<&'a str> {
        let cells = self.table.rows().iter().flatten();
        let texts = cells.filter_map(Cell::text);
        texts.flat_map(|text| text.marked(meaning)).collect()
    }

    /// The parts of its cells which link somewhere, with where they link to,
    /// row by row.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Cell, Table, Text, testing};
    ///
    /// let (_, described) = testing::record(|scope| {
    ///     let mut table = Table::new().column("crate");
    ///     table.row([Cell::from(Text::new().link("serde", "https://serde.rs"))]);
    ///     scope.print(table);
    /// });
    ///
    /// assert_eq!(described.table().links(), [("serde", "https://serde.rs")]);
    /// ```
    pub fn links(&self) -> Vec<(&'a str, &'a str)> {
        let cells = self.table.rows().iter().flatten();
        let texts = cells.filter_map(Cell::text);
        texts.flat_map(Text::linked).collect()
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
/// let (_, described) = testing::record(|scope| {
///     scope.print(Diff::created("worker.toml", "replicas = 1\n"));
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
    /// let (_, described) = testing::record(|scope| scope.print(Diff::removed("old.toml", "")));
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
    /// let diff = Diff::changed("web.toml", "a\n", "b\n");
    /// let (_, described) = testing::record(|scope| scope.print(diff));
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
    /// let (_, described) = testing::record(|scope| scope.print(Diff::removed("old.toml", "a\n")));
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

            text_block(f, format_args!("{indent}  "), label, value)?;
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
    DescribedProgram<'_>,
    DescribedDiagnostic<'_>,
    DescribedResult<'_>,
    DescribedList<'_>,
    DescribedTable<'_>,
    DescribedDiff<'_>,
);

/// Text where how it ends matters.
fn text_block(
    f: &mut fmt::Formatter<'_>,
    indent: fmt::Arguments<'_>,
    label: &str,
    value: &str,
) -> fmt::Result {
    let is_ended = value.is_empty() || value.ends_with('\n');
    let note = if is_ended {
        ""
    } else {
        " (no newline at the end)"
    };
    writeln!(f, "{indent}{label}{note}:")?;

    // NB: Not `str::lines`, since how a line ends can be what changed.
    for value in value.split_terminator('\n') {
        write!(f, "{indent}  ")?;
        line(f, value)?;
        f.write_char('\n')?;
    }

    Ok(())
}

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
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::thread;

    use super::*;
    use crate::Step;

    pub(super) fn panic_of(f: impl FnOnce()) -> String {
        let panic = catch_unwind(AssertUnwindSafe(f)).unwrap_err();
        panic.downcast_ref::<String>().unwrap().clone()
    }

    pub(super) fn upgrade(scope: &Scope, log: impl FnOnce(&Step)) {
        let group = scope.group("upgrade", 3);

        let task = group.task("repos/a");
        task.step("cargo build").skip("nothing changed");
        task.ok();

        let task = group.task("repos/b");
        let step = task.step("cargo build");
        step.output("\x1b[31merror\x1b[0m: no\nfailed\n");
        step.progress(1, 2);
        step.warning("old\nindex");
        log(&step);
        step.hint("try again");
        step.fail_with(&io::Error::other("exit code 1"));
        drop(task);

        scope.warning("no license file").hint("add one");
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
    fn what_is_cleared_is_not_recorded() {
        let (_, described) = record(|scope| {
            let step = scope.step("installing");
            step.activity("tools.tar.gz");
            step.progress(1, 2);
            step.progress_bytes(5, None);
            step.clear_activity();
            step.clear_progress();
            step.ok();
        });

        let step = described.task("installing");
        assert_eq!(step.activity(), None);
        assert_eq!(step.progress(), None);
    }

    #[test]
    fn failure_shows_diagnostics() {
        let (_, described) = record(|scope| {
            let group = scope.group("check", 1);
            let task = group.task("web");

            task.emit(
                Diagnostic::error("unknown key `tiemout`")
                    .rule("unknown-key")
                    .file("web.toml")
                    .line(14)
                    .column(1)
                    .hint("did you mean `timeout`?"),
            );

            let step = task.step("image");
            step.emit(Diagnostic::warning("two\nlines").note("a note"));
            step.ok();
            task.ok();

            scope.emit(Diagnostic::warning("outside"));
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
        let (_, described) = record(|scope| {
            scope.watch("serve").run(|watch| {
                watch.build("build").run(|scope| {
                    scope.result("48 pages");
                    scope.step("rendering").run(|_| io::Result::Ok(()))
                })?;

                watch.serving("http://127.0.0.1:8080");
                watch.serving("http://127.0.0.1:8080");
                watch
                    .step("opening a browser")
                    .run(|_| io::Result::Ok(()))?;
                watch.warning("the backend is down");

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
    waiting for changes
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
    fn a_watch_only_waits_if_it_said_so() {
        let (_, described) = record(|scope| {
            let watch = scope.watch("serve");
            watch.build("build").ok();
            watch.serving("here");
            watch.ok();

            let watch = scope.watch("both");
            watch.serving("here");
            watch.waiting();
            watch.ok();

            let watch = scope.watch("proxy");
            watch.watching(["docs", "quill.toml"]);
            watch.watching(["docs"]);
            watch.forwarding("/api", "there");
            watch.forwarding("/api", "there");
            watch.forwarding("/ws", "there");
            watch.ok();
        });

        let expected = "\
group serve (of 1)
  task serve: ok
    serving: here
    step build: ok
group both (of 1)
  task both: ok
    serving: here
    waiting for changes
group proxy (of 1)
  task proxy: ok
    forwarding: /api to there
    forwarding: /ws to there
    watching: docs
    watching: quill.toml
";

        assert_eq!(described.to_string(), expected);

        let proxy = described.task("proxy");
        assert!(!proxy.is_up());
        assert_eq!(proxy.watched_paths(), ["docs", "quill.toml"]);
        assert_eq!(proxy.routes(), [("/api", "there"), ("/ws", "there")]);
    }

    #[test]
    fn a_watch_which_is_not_up() {
        let (_, described) = record(|scope| {
            _ = scope.watch("serve").run(|watch| {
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
        let (_, described) = record(|scope| {
            scope.step("checking").run(|scope| {
                thread::scope(|threads| {
                    threads.spawn(|| scope.emit(Diagnostic::error("broken")));
                });

                io::Result::Ok(())
            })
        });

        let found = described.task("checking").diagnostics();
        assert_eq!(found[0].message(), "broken");
    }

    fn results(scope: &Scope) {
        scope.print(List::new(["api", "two\nlines"]));

        let mut table = Table::new().column("service").number("image");
        table.row([Cell::from("api"), Cell::bytes(31_000_000)]);
        table.row(["web"]);
        scope.print(table);

        scope.print(Diff::changed("same.toml", "a\n", "a\n"));
        scope.print(Diff::changed("web.toml", "a\r\nb\n", "a\nb"));
        scope.print(Diff::created("new.toml", ""));
        scope.print(Diff::removed("old.toml", "a\n"));
    }

    #[test]
    fn failure_shows_results() {
        let ((), described) = record(results);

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
        let ((), described) = record(|scope| scope.print(List::new(["api"])));
        assert_eq!(described.list().items(), ["api"]);

        let expected = "in what was described:\n\nresults\n  list\n    item: api\n";

        let panic = panic_of(|| {
            described.table();
        });

        assert_eq!(panic, format!("there is no table {expected}"));
    }

    #[test]
    fn data_is_recorded_byte_for_byte() {
        let data = |bytes: &'static [u8]| record(|scope| scope.print(Data::new(bytes))).1;
        let described = data(b"a\t\r\nb\xff");

        assert_eq!(described.data().bytes(), b"a\t\r\nb\xff");
        assert!(matches!(
            described.results()[..],
            [DescribedResult::Data(_)]
        ));
        assert_ne!(described, data(b"a\t\r\nb\xfe"));
        assert_eq!(
            described.to_string(),
            "results\n  data (no newline at the end):\n    a\t\\r\n    b\u{fffd}\n"
        );
    }

    #[test]
    fn results_are_compared() {
        let list = |items: &'static [&'static str]| {
            record(|scope| scope.print(List::new(items.iter().copied()))).1
        };

        assert_eq!(list(&["api"]), list(&["api"]));
        assert_ne!(list(&["api"]), list(&["web"]));
        assert_ne!(list(&["api"]), record(|_| {}).1);
    }

    #[test]
    fn results_of_tasks_are_in_order() {
        let (_, described) = record(|scope| {
            scope.step("listing").run(|scope| {
                results(scope);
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
        let (_, described) = record(|scope| {
            let step = scope.step("fetching");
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
        let took = |scope: &Scope, millis| {
            let step = scope.step("fetching").took(Duration::from_millis(millis));
            step.ok();
        };

        assert_eq!(
            record(|scope| took(scope, 1)).1,
            record(|scope| took(scope, 2)).1
        );
        assert_ne!(record(|scope| took(scope, 1)).1, record(|_| {}).1);
    }

    #[test]
    fn warnings_and_hints_are_from_everywhere() {
        let (_, described) = record(|scope| upgrade(scope, |_| ()));
        assert_eq!(described.warnings(), ["old\nindex", "no license file"]);
        assert_eq!(described.hints(), ["try again"]);
        assert!(described.task("repos/b").warnings().is_empty());
    }

    #[test]
    fn notes_are_from_everywhere() {
        let (_, described) = record(|scope| {
            scope.note("outside");

            let step = scope.step("deploying");
            step.note("logging into moore");
            step.note("linked\nbinary");
            step.ok();
        });

        assert_eq!(
            described.notes(),
            ["logging into moore", "linked\nbinary", "outside"]
        );

        let task = described.task("deploying");
        assert_eq!(task.notes(), ["logging into moore", "linked\nbinary"]);

        let expected = "\
group deploying (of 1)
  task deploying: ok
    note: logging into moore
    note:
      linked
      binary
outside of any task
  note: outside
";

        assert_eq!(described.to_string(), expected);
    }

    #[test]
    fn errors_give_hints() {
        let errors = || Errors::new().on(|_: &io::Error, report| report.hint("look"));

        let (_, described) = Recorder::new().errors(errors()).record(|scope| {
            let step = scope.step("reading");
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

        let (_, described) = Recorder::new().errors(errors).record(|scope| {
            scope.step("outer").run(|scope| {
                scope
                    .step("inner")
                    .run(|_| Err::<(), _>(io::Error::other("gone")))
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
        let (_, described) = record(|scope| {
            let deploy = scope.parallel("deploy").at_once(1);

            let deployed = deploy.run([("eu", 1), ("us", 2)], |scope, n| {
                scope.step("building").run(|scope| {
                    // Each item is run by a thread of its own.
                    scope
                        .parallel("images")
                        .at_once(2)
                        .run([("api", 1), ("web", 2)], |scope, image| {
                            scope.step("pulling").run(|scope| {
                                scope.result(format_args!("{n}/{image}"));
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

        assert_eq!(described.groups().len(), 3);
        assert_eq!(described.tasks().len(), 6);

        let (_, described) = record(|scope| {
            scope.step("building").run(|scope| {
                scope.group("images", 1).task("api").ok();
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

        let ask = |scope: &Scope| scope.confirm("go on?", "pass `--yes`").ask();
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

        let asked = scope.confirm("go on?", "pass `--yes`").ask();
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
            ask.run(|scope| scope.confirm("go on?", "pass `--yes`").ask())
                .unwrap()
        );

        let described = recorder.end();
        assert_eq!(described.warnings(), ["first"]);
        assert_eq!(described.task("reading").outcome(), Outcome::Cancelled);
        assert_eq!(described.questions(), ["go on?"]);
    }

    #[test]
    fn recordings_nest() {
        let (inner, outer) = record(|scope| {
            let ((), inner) = record(|scope| scope.step("inside").skip("a"));
            scope.step("outside").skip("b");
            inner
        });

        assert_eq!(inner.tasks().len(), 1);
        assert_eq!(outer.tasks().len(), 1);
        assert_eq!(outer.task("outside").outcome(), Outcome::Skipped("b"));
    }

    #[test]
    fn errors_after_an_interrupt_cancel() {
        let error = || io::Error::other("interrupted");

        let (stopped, described) = record(|scope| {
            let all = scope.step("all");
            let failed = scope
                .parallel("check")
                .run([("api", ())], |_, ()| Err::<(), _>(error()));
            let group = scope.group("deploy", 3);
            let [run, with, by_hand] = ["run", "with", "by hand"].map(|name| group.task(name));

            let stopped = scope.parallel("stop").run([("web", ())], |scope, ()| {
                scope.interrupt().set();
                scope.step("uploading").run(|_| Err::<(), _>(error()))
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
        let (outcome, described) = record(|scope| {
            let outcomes = scope.parallel("deploy").run([("api", ())], |scope, ()| {
                let built = scope
                    .step("building")
                    .run(|_| Err::<(), _>(io::Error::other("no disk")));
                scope.interrupt().set();
                built
            });

            outcomes.into_iter().next()
        });

        assert!(matches!(outcome, Some(crate::Outcome::Failed(..))));
        assert_eq!(described.task("api").outcome(), Outcome::Failed);
    }
}
