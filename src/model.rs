//! Groups, tasks, steps, feedback and outcomes, with nothing about how they are
//! shown.
//!
//! What happens is told as a [`Change`] to a [`Sink`]. A change names what it is
//! about by an id, which whoever starts a group, task or step picks with
//! [`GroupId::next`] or [`NodeId::next`]. Starting something therefore never
//! waits for an answer.
//!
//! [`Current`] is the sink used by a thread, and the task or step it is running.
//! Code which describes something, logs, or finds something sends changes
//! through it:
//!
//! ```text
//! if let Some(current) = Current::get() {
//!     current.feedback(Feedback::Activity(String::from("updating index")));
//! }
//! ```
//!
//! A sink which has to know what is running keeps a [`State`](state::State),
//! and one for tests a [`Record`](record::Record) of everything.

pub(crate) mod record;
pub(crate) mod state;

use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;

use crate::app;
use crate::diagnostic::Diagnostic;
use crate::error::Error;
use crate::host::Host;
use crate::output::Printed;
use crate::parallel::Interrupt;
use crate::prompt::{Asking, Question, Stage};
use crate::report::Errors;

/// Identifies a group. No two in a process are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct GroupId(u64);

impl GroupId {
    pub(crate) fn next() -> Self {
        Self(next_id())
    }
}

/// Identifies a task or step. No two in a process are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct NodeId(u64);

impl NodeId {
    pub(crate) fn next() -> Self {
        Self(next_id())
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Receives what happens.
///
/// Changes arrive from any thread. Those about a group, task or step which isn't
/// running, since it ended or never started, are ignored. Only log events and
/// diagnostics are not: one which arrives too late is outside of any task.
///
/// What the time is when one arrives is up to the sink, as a duration since the
/// start of the run. There is no clock which works everywhere: that of the
/// standard library panics in a browser.
///
/// A sink which logs while it handles a change is called again by the same
/// thread, so it must not hold a lock while it does.
pub(crate) trait Sink: Send + Sync {
    fn send(&self, change: Change);

    /// What the application knows about its errors, if it said so.
    fn errors(&self) -> Option<&Errors> {
        None
    }

    /// What is set once the user wants the run to stop, if there is a way to.
    fn interrupt(&self) -> Option<&Interrupt> {
        None
    }

    /// What the application runs in, if that isn't a process of its own.
    fn host(&self) -> Option<&Arc<dyn Host>> {
        None
    }

    /// Whether a step of `node` failed with `failure` already, or with what
    /// caused it.
    fn is_told(&self, _node: NodeId, _failure: &Failure) -> bool {
        false
    }

    /// Whether the run has ended, so that what is sent is ignored.
    fn is_over(&self) -> bool {
        false
    }

    /// Whether `node` was started and isn't over yet.
    fn is_running(&self, _node: NodeId) -> bool {
        true
    }

    /// Ask the user something and block until there is an answer.
    ///
    /// It is given up on once `is_dropped`, since nobody waits for the answer.
    fn ask(&self, asking: Asking<'_>, _is_dropped: &dyn Fn() -> bool) -> Result<String, Error> {
        Err(asking.question.without_terminal())
    }

    /// Ask the user something without blocking, until this is dropped. `None` if
    /// only [`Sink::ask`] can be used.
    fn ask_async<'a>(
        &'a self,
        _asking: Asking<'a>,
    ) -> Option<BoxFuture<'a, Result<String, Error>>> {
        None
    }

    /// Whether [`Sink::ask`] can take a while.
    fn waits_for_answers(&self) -> bool {
        false
    }

    /// What leaves the terminal to a program, if there is something to pause.
    fn stage(&self) -> Option<Stage<'_>> {
        None
    }
}

/// Something which happened.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Change {
    GroupStarted {
        id: GroupId,
        /// The task or step it was started in, which it is a part of, or `None`
        /// outside of one.
        parent: Option<NodeId>,
        name: String,
        /// How many tasks there will be, if that is known.
        total: Option<u64>,
    },
    /// How many tasks a group has became known, or changed.
    GroupTotal { id: GroupId, total: u64 },
    /// A group is over. Tasks still running in it are cancelled.
    GroupEnded { id: GroupId },
    TaskStarted {
        id: NodeId,
        group: GroupId,
        name: String,
    },
    StepStarted {
        id: NodeId,
        /// The task or step it is a part of.
        parent: NodeId,
        name: String,
    },
    /// A task which keeps running until it is told to stop, such as a server. It
    /// builds something, and does so again whenever that has to change.
    WatchStarted {
        id: NodeId,
        group: GroupId,
        name: String,
    },
    /// A step of a watch, which is its first build or a later one.
    BuildStarted {
        id: NodeId,
        watch: NodeId,
        name: String,
        /// Why it was started, such as `docs/install.md changed`.
        trigger: Option<String>,
    },
    /// A watch is up. From then on it waits for a change whenever nothing is
    /// built.
    Up {
        id: NodeId,
        /// Where it can be reached, which is added to what was told before.
        address: Option<String>,
    },
    /// The innermost task or build which `node` is, or is a step of, turned out to
    /// not be needed. It goes on, and is skipped if it ends with [`Outcome::Ok`].
    /// Replaces the reason given before.
    TaskSkipped { node: NodeId, reason: String },
    /// A task or step is over. Steps still running in it are cancelled, and groups
    /// are over as well.
    ///
    /// One which is skipped is started and then ended right away.
    Ended {
        id: NodeId,
        outcome: Outcome,
        /// How long it took, if that is known better than from when the changes
        /// arrived.
        took: Option<Duration>,
    },
    Feedback {
        /// The task or step it is about, or `None` outside of one.
        node: Option<NodeId>,
        feedback: Feedback,
    },
    #[cfg_attr(not(feature = "tracing01"), allow(dead_code))]
    Log {
        /// The task or step it happened in, or `None` outside of one.
        node: Option<NodeId>,
        event: LogEvent,
    },
    /// Something was found which the user can fix.
    Diagnostic {
        /// The task or step which found it, or `None` outside of one.
        node: Option<NodeId>,
        diagnostic: Diagnostic,
    },
    /// What the command was run for, or a part of it. It is not about a task or
    /// step, even if one was running.
    Printed(Printed),
}

/// What is known of a task or step while it runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Feedback {
    /// What it is on right now. Replaces the one before it.
    Activity(String),
    /// How far it has come. Replaces the one before it.
    Progress(Progress),
    /// What a program printed, as it was printed: it can hold anything, escape
    /// sequences and parts of lines included.
    Output(Vec<u8>),
    Warning(Warning),
    /// What the user can do about how it ends.
    Hint(String),
    /// What came out of it, such as `3 files changed`. Replaces the one before
    /// it.
    Result(String),
    /// The error it is about to end with, which came after an interrupt. It is
    /// therefore cancelled, and didn't fail.
    Interrupted(Failure),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Warning {
    pub(crate) message: String,
    /// What the user can do about it.
    pub(crate) hints: Vec<String>,
}

impl Warning {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hints: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    pub(crate) unit: Unit,
    /// Can be more than `total`, which is sometimes only a guess.
    pub(crate) done: u64,
    pub(crate) total: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Items,
    Bytes,
}

/// How a task or step ended.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    Ok,
    /// It has no failure if there is nothing to say about it, such as when that
    /// was already said by a step.
    Failed(Option<Failure>),
    Skipped {
        reason: String,
    },
    /// It was stopped before it was done, or never got to run.
    Cancelled,
}

/// An error, taken apart so that it can be shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Failure {
    pub(crate) message: String,
    /// Outermost first.
    pub(crate) causes: Vec<String>,
    pub(crate) hints: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LogEvent {
    pub(crate) level: Level,
    /// Where it comes from, such as `hyper_util::client`.
    pub(crate) target: String,
    pub(crate) message: String,
    pub(crate) fields: Vec<Field>,
    /// The spans it happened in, outermost first.
    pub(crate) spans: Vec<Span>,
}

impl fmt::Display for LogEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}:", self.level, self.target)?;

        if !self.message.is_empty() {
            write!(f, " {}", self.message)?;
        }

        for field in &self.fields {
            write!(f, " {}={}", field.name, field.value)?;
        }

        for span in self.spans.iter().rev() {
            write!(f, " in {}", span.name)?;

            for field in &span.fields {
                write!(f, " {}={}", field.name, field.value)?;
            }
        }

        Ok(())
    }
}

/// How important a log event is, the least important first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    #[cfg_attr(not(feature = "tracing01"), allow(dead_code))]
    Error,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub(crate) name: String,
    pub(crate) fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) value: String,
}

thread_local! {
    static CURRENT: Cell<Option<Current>> = const { Cell::new(None) };
}

static DEFAULT: OnceLock<Weak<dyn Sink>> = OnceLock::new();

/// Where the changes of a thread go, and the task or step it is running.
#[derive(Clone)]
pub(crate) struct Current {
    sink: Arc<dyn Sink>,
    /// The task or step this is, after those it was started in. Empty outside of
    /// one.
    path: Arc<[NodeId]>,
    /// That of the group it runs in, used instead of the one of the sink.
    interrupt: Option<Interrupt>,
}

/// There is nobody to tell, but there is still something to carry along.
struct Nobody;

impl Sink for Nobody {
    fn send(&self, _: Change) {}

    // NB: The user is still there.
    fn ask(&self, asking: Asking<'_>, is_dropped: &dyn Fn() -> bool) -> Result<String, Error> {
        app::alone().sink.ask(asking, is_dropped)
    }

    fn waits_for_answers(&self) -> bool {
        app::alone().sink.waits_for_answers()
    }
}

impl Current {
    pub(crate) fn new(sink: Arc<dyn Sink>, node: Option<NodeId>) -> Self {
        Self {
            sink,
            path: node.into_iter().collect(),
            interrupt: None,
        }
    }

    pub(crate) fn nobody() -> Self {
        Self::new(Arc::new(Nobody), None)
    }

    /// What was last entered on this thread and not left, or else the default
    /// sink outside of any task. `None` if there is no default either, or if it is
    /// gone.
    pub(crate) fn get() -> Option<Self> {
        // NB: This fails while the thread is shutting down, which logging does
        // not have to care about.
        let current = CURRENT.try_with(|cell| {
            let current = cell.take();
            cell.set(current.clone());
            current
        });

        current
            .ok()
            .flatten()
            .or_else(|| Some(Self::new(DEFAULT.get()?.upgrade()?, None)))
    }

    /// Use `sink` on every thread which has not entered anything, for as long as
    /// something else keeps it. Returns `false` if there is a default already,
    /// which is then kept.
    ///
    /// This is for the application. Tests enter a sink of their own instead,
    /// which keeps them apart.
    pub(crate) fn set_default<S>(sink: &Arc<S>) -> bool
    where
        S: Sink + 'static,
    {
        let sink = Arc::downgrade(sink);
        DEFAULT.set(sink).is_ok()
    }

    /// Make this the current one of this thread until the guard is dropped.
    ///
    /// A future does this each time it is polled, and never holds the guard
    /// across an `.await`.
    pub(crate) fn enter(self) -> Entered {
        Entered {
            previous: CURRENT
                .try_with(|cell| cell.replace(Some(self)))
                .ok()
                .flatten(),
            _not_send: PhantomData,
        }
    }

    /// The same sink, with a task or step which is started in this.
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

    #[cfg(feature = "tracing01")]
    pub(crate) fn sink(&self) -> &Arc<dyn Sink> {
        &self.sink
    }

    pub(crate) fn node(&self) -> Option<NodeId> {
        self.path.last().copied()
    }

    pub(crate) fn path(&self) -> &Arc<[NodeId]> {
        &self.path
    }

    pub(crate) fn send(&self, change: Change) {
        self.sink.send(change);
    }

    /// What the application knows about its errors, if it said so.
    pub(crate) fn errors(&self) -> Option<&Errors> {
        self.sink.errors()
    }

    pub(crate) fn interrupt(&self) -> Option<&Interrupt> {
        self.interrupt.as_ref().or_else(|| self.sink.interrupt())
    }

    pub(crate) fn host(&self) -> Option<&Arc<dyn Host>> {
        self.sink.host()
    }

    /// Whether the task or step this is in has ended, or the whole run.
    pub(crate) fn is_over(&self) -> bool {
        self.sink.is_over() || self.node().is_some_and(|node| !self.sink.is_running(node))
    }

    /// Whether the whole run has ended, or is to.
    pub(crate) fn is_stopped(&self) -> bool {
        self.sink.is_over() || self.interrupt().is_some_and(Interrupt::is_set)
    }

    /// Whether a step of the current task or step failed with this already.
    pub(crate) fn is_told(&self, failure: &Failure) -> bool {
        self.node()
            .is_some_and(|node| self.sink.is_told(node, failure))
    }

    /// Ask the user something. It is given up on once `is_dropped`, or once the
    /// task or step this is in has ended.
    pub(crate) fn ask(
        &self,
        question: &Question,
        is_dropped: &dyn Fn() -> bool,
    ) -> Result<String, Error> {
        // NB: The sink only knows about its own interrupt.
        let is_interrupted = || self.interrupt.as_ref().is_some_and(Interrupt::is_set);

        self.sink.ask(self.asking(question), &|| {
            is_dropped() || is_interrupted() || self.is_over()
        })
    }

    /// Ask the user something without blocking, until this is dropped. `None` if
    /// only [`Current::ask`] can be used.
    pub(crate) fn ask_async<'a>(
        &'a self,
        question: &'a Question,
    ) -> Option<BoxFuture<'a, Result<String, Error>>> {
        self.sink.ask_async(self.asking(question))
    }

    fn asking<'a>(&'a self, question: &'a Question) -> Asking<'a> {
        Asking {
            question,
            node: self.node(),
            path: &self.path,
        }
    }

    pub(crate) fn waits_for_answers(&self) -> bool {
        self.sink.waits_for_answers()
    }

    pub(crate) fn stage(&self) -> Option<Stage<'_>> {
        self.sink.stage()
    }

    /// Tell something about the current task or step.
    pub(crate) fn feedback(&self, feedback: Feedback) {
        self.send(Change::Feedback {
            node: self.node(),
            feedback,
        });
    }
}

/// Goes back to what was current before when dropped.
#[must_use = "what was entered is left when this is dropped"]
pub(crate) struct Entered {
    previous: Option<Current>,
    /// It belongs to the thread it was made on.
    _not_send: PhantomData<*const ()>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.previous.take();
        _ = CURRENT.try_with(|cell| cell.replace(previous));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread;

    use super::*;

    #[derive(Default)]
    struct Record(Mutex<Vec<Change>>);

    impl Sink for Record {
        fn send(&self, change: Change) {
            self.0.lock().unwrap().push(change);
        }
    }

    fn node() -> Option<NodeId> {
        Current::get().and_then(|current| current.node())
    }

    #[test]
    fn ids_differ() {
        assert_ne!(NodeId::next(), NodeId::next());
        assert_ne!(GroupId::next(), GroupId::next());
    }

    #[test]
    fn entering_nests() {
        let outside = Current::new(Arc::new(Record::default()), None);
        let (task, step) = (NodeId::next(), NodeId::next());

        let entered = outside.with_node(task).enter();
        assert_eq!(node(), Some(task));

        {
            let _entered = outside.with_node(step).enter();
            assert_eq!(node(), Some(step));
        }

        assert_eq!(node(), Some(task));

        {
            let _entered = outside.enter();
            assert_eq!(node(), None);
        }

        assert_eq!(node(), Some(task));
        drop(entered);
        assert_eq!(node(), None);
    }

    #[test]
    fn threads_are_apart() {
        let sink = Arc::new(Record::default());
        let task = NodeId::next();
        let current = Current::new(sink.clone(), Some(task));
        let _entered = current.clone().enter();

        thread::spawn(move || {
            assert_eq!(node(), None);
            let _entered = current.enter();
            assert_eq!(node(), Some(task));
        })
        .join()
        .unwrap();

        assert_eq!(node(), Some(task));
    }

    #[test]
    fn feedback_is_about_the_current_node() {
        let sink = Arc::new(Record::default());
        let task = NodeId::next();
        let feedback = Feedback::Activity(String::from("updating index"));

        {
            let _entered = Current::new(sink.clone(), Some(task)).enter();
            Current::get().unwrap().feedback(feedback.clone());
        }

        let expected = Change::Feedback {
            node: Some(task),
            feedback,
        };

        assert_eq!(*sink.0.lock().unwrap(), [expected]);
    }
}
