//! Groups, tasks, steps, feedback and outcomes, with nothing about how they are
//! shown.
//!
//! What happens is told as a [`Change`] to a [`Sink`], which is that of an
//! application or of a test. Nothing is known about a sink other than by those who
//! hold it: a [`Scope`](crate::Scope) has the one it reports to, and the task or
//! step it is about.
//!
//! A change names what it is about by an id, which whoever starts a group, task or
//! step takes from the [`Ids`] of the sink. Starting something therefore never
//! waits for an answer.
//!
//! A sink which has to know what is running keeps a [`State`](state::State),
//! and one for tests a [`Record`](record::Record) of everything.

pub(crate) mod record;
pub(crate) mod state;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;

use crate::diagnostic::Diagnostic;
use crate::error::Error;
use crate::host::Host;
use crate::output::Printed;
use crate::parallel::Interrupt;
use crate::program::Exit;
use crate::prompt::{Asking, Stage};
use crate::report::Errors;
use crate::settings::Stream;

/// Identifies a group. No two of a sink are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct GroupId(u64);

/// Identifies a task or step. No two of a sink are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct NodeId(u64);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Identifies a program which was run. No two of a sink are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ProgramId(u64);

/// Gives out the ids for one sink.
#[derive(Debug, Default)]
pub(crate) struct Ids(AtomicU64);

impl Ids {
    pub(crate) fn group(&self) -> GroupId {
        GroupId(self.next())
    }

    pub(crate) fn node(&self) -> NodeId {
        NodeId(self.next())
    }

    pub(crate) fn program(&self) -> ProgramId {
        ProgramId(self.next())
    }

    fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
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

    /// Where the ids in the changes sent to this come from.
    fn ids(&self) -> &Ids;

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

    /// Whether what is running is redrawn in place.
    fn is_live(&self) -> bool {
        false
    }

    /// Whether what the application writes to `stream` itself is to be coloured.
    fn is_colored(&self, _stream: Stream) -> bool {
        false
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

    /// Whether a question would be put to someone.
    fn can_ask(&self) -> bool {
        false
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
    /// A watch is up. With an address this says where it can be reached, and
    /// without one that from then on it waits for a change whenever nothing is
    /// built. A [`Change::BuildStarted`] with a trigger says the latter too.
    Up {
        id: NodeId,
        /// Where it can be reached, which is added to what was told before.
        address: Option<String>,
    },
    /// What a watch looks for changes in, which is added to what was told
    /// before. It does not say that the watch is up, [`Change::Up`] does.
    Watching { id: NodeId, paths: Vec<String> },
    /// What a watch passes on, such as a proxy, which is added to what was told
    /// before. It does not say that the watch is up, [`Change::Up`] does.
    Forwarding { id: NodeId, route: Route },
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
    /// What the command was run for, or a part of it. It is not ignored if the
    /// task or step is over: it is then outside of any task.
    Printed {
        /// The task or step it was printed in, or `None` outside of one.
        node: Option<NodeId>,
        printed: Printed,
    },
    /// A program was started by the application.
    ProgramStarted {
        id: ProgramId,
        /// The task or step which runs it, or `None` outside of one.
        node: Option<NodeId>,
        invocation: Invocation,
    },
    /// What a program printed, in the same way as [`Feedback::Output`].
    ProgramOutput { id: ProgramId, output: Vec<u8> },
    /// A program is over, which it also is once what runs it is.
    ProgramEnded {
        id: ProgramId,
        /// `None` if it wasn't told how, as when it was cancelled.
        exit: Option<Exit>,
    },
}

/// A program, as it was run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Invocation {
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    /// Where it runs, if that was said.
    pub(crate) host: Option<String>,
    pub(crate) importance: Importance,
}

/// How much a program is of interest to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Importance {
    /// It only looks something up.
    Lookup,
    Ordinary,
    /// The user asked for it to be run.
    Wanted,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Route {
    pub(crate) from: String,
    pub(crate) to: String,
}

/// What is known of a task or step while it runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Feedback {
    /// What it is on right now. Replaces the one before it.
    Activity(String),
    /// How far it has come. Replaces the one before it.
    Progress(Progress),
    /// It is no longer on what was said last.
    ClearActivity,
    /// How far it has come no longer applies, be it items or bytes.
    ClearProgress,
    /// What a program printed, as it was printed: it can hold anything, escape
    /// sequences and parts of lines included.
    Output(Vec<u8>),
    Warning(Warning),
    /// Something worth keeping, which is neither a warning nor what came out of
    /// it.
    Note(String),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_differ() {
        let ids = Ids::default();
        assert_ne!(ids.node(), ids.node());
        assert_ne!(ids.group(), ids.group());
    }
}
