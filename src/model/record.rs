//! Everything which was described.

use std::collections::HashMap;
use std::time::Duration;

use super::state::{Ended, EndedGroup, EndedNode, EndedProgram, State};
use super::{Change, Failure, Feedback, GroupId, LogEvent, NodeId};
use crate::diagnostic::Diagnostic;
use crate::output::Printed;

/// Remembers everything which happens, for tests.
#[derive(Debug, Default)]
pub(crate) struct Record {
    state: State,
    /// The order things were started in, which isn't the one they end in.
    groups: HashMap<GroupId, usize>,
    nodes: HashMap<NodeId, usize>,
    ended: Vec<Ended>,
    outside: Vec<Feedback>,
    logs: Vec<(Option<NodeId>, LogEvent)>,
    diagnostics: Vec<(Option<NodeId>, Diagnostic)>,
    printed: Vec<(Option<NodeId>, Printed)>,
}

/// What was described from beginning to end.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Described {
    /// In the order they were started, as are the nodes.
    pub(crate) groups: Vec<EndedGroup>,
    /// The tasks and steps of every group. A step comes after what it is a part
    /// of, but not always right after, since tasks run at the same time.
    pub(crate) nodes: Vec<EndedNode>,
    /// Feedback outside of any task, in the order it arrived.
    pub(crate) outside: Vec<Feedback>,
    /// The programs run outside of any task, in the order they ended. Those of a
    /// task or step are with it.
    pub(crate) programs: Vec<EndedProgram>,
    /// Log events in the order they arrived, with the task or step they
    /// happened in.
    pub(crate) logs: Vec<(Option<NodeId>, LogEvent)>,
    /// What was found, in the same way.
    pub(crate) diagnostics: Vec<(Option<NodeId>, Diagnostic)>,
    /// What the command was run for, in the order it was printed, in the same
    /// way.
    pub(crate) printed: Vec<(Option<NodeId>, Printed)>,
}

impl Record {
    /// Take in a change which arrived at `now`. The same ones are ignored as by
    /// [`State::apply`].
    pub(crate) fn apply(&mut self, change: Change, now: Duration) {
        let mut group = None;
        let mut started = None;

        match &change {
            Change::GroupStarted { id, .. } => group = Some(*id),
            Change::TaskStarted { id, .. }
            | Change::StepStarted { id, .. }
            | Change::WatchStarted { id, .. }
            | Change::BuildStarted { id, .. } => started = Some(*id),
            Change::Feedback {
                node: None,
                feedback,
            } => self.outside.push(feedback.clone()),
            Change::Log { node, event } => {
                let node = node.filter(|node| self.state.node(*node).is_some());
                self.logs.push((node, event.clone()));
            }
            Change::Diagnostic { node, diagnostic } => {
                let node = node.filter(|node| self.state.node(*node).is_some());
                self.diagnostics.push((node, diagnostic.clone()));
            }
            Change::Printed { node, printed } => {
                let node = node.filter(|node| self.state.node(*node).is_some());
                self.printed.push((node, printed.clone()));
            }
            _ => {}
        }

        self.ended.extend(self.state.apply(change, now));

        if let Some(id) = group {
            let next = self.groups.len();
            self.groups.entry(id).or_insert(next);
        }

        // It isn't there if what it is a part of wasn't running.
        if let Some(id) = started.filter(|id| self.state.node(*id).is_some()) {
            let next = self.nodes.len();
            self.nodes.entry(id).or_insert(next);
        }
    }

    pub(crate) fn is_running(&self, node: NodeId) -> bool {
        self.state.node(node).is_some()
    }

    pub(crate) fn is_told(&self, node: NodeId, failure: &Failure) -> bool {
        self.state.is_told(node, failure)
    }

    /// What was described, where anything still running at `now` is cancelled.
    pub(crate) fn finish(mut self, now: Duration) -> Described {
        self.ended.extend(self.state.end_all(now));

        let mut described = Described {
            outside: self.outside,
            logs: self.logs,
            diagnostics: self.diagnostics,
            printed: self.printed,
            ..Described::default()
        };

        for ended in self.ended {
            match ended {
                Ended::Node(node) => described.nodes.push(*node),
                Ended::Group(group) => described.groups.push(group),
                Ended::Program(program) if program.program.node.is_none() => {
                    described.programs.push(*program);
                }
                Ended::Program(..) => {}
            }
        }

        described
            .groups
            .sort_by_key(|g| self.groups.get(&g.group.id));

        described.nodes.sort_by_key(|n| self.nodes.get(&n.node.id));

        described
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Ids, Level, Outcome, Warning};
    use super::*;

    fn log(message: &str) -> LogEvent {
        LogEvent {
            level: Level::Info,
            target: String::from("app"),
            message: message.to_owned(),
            fields: Vec::new(),
            spans: Vec::new(),
        }
    }

    #[test]
    fn everything_is_there_in_order() {
        let now = Duration::ZERO;
        let mut record = Record::default();
        let ids = Ids::default();
        let group = ids.group();
        let [one, two, step, unknown] = [(); 4].map(|()| ids.node());
        let outside = Feedback::Warning(Warning::new("outside"));

        let skipped = Outcome::Skipped {
            reason: String::from("not needed"),
        };

        for change in [
            Change::GroupStarted {
                id: group,
                parent: None,
                name: String::from("group"),
                total: Some(2),
            },
            Change::TaskStarted {
                id: one,
                group,
                name: String::from("one"),
            },
            Change::TaskStarted {
                id: two,
                group,
                name: String::from("two"),
            },
            Change::StepStarted {
                id: step,
                parent: one,
                name: String::from("step"),
            },
            Change::StepStarted {
                id: unknown,
                parent: unknown,
                name: String::from("ignored"),
            },
            Change::Feedback {
                node: None,
                feedback: outside.clone(),
            },
            Change::Log {
                node: Some(step),
                event: log("inside"),
            },
            Change::Log {
                node: None,
                event: log("outside"),
            },
            Change::Log {
                node: Some(unknown),
                event: log("unknown"),
            },
            Change::Ended {
                id: step,
                outcome: skipped.clone(),
                took: None,
            },
            Change::Ended {
                id: two,
                outcome: Outcome::Ok,
                took: None,
            },
            Change::Log {
                node: Some(two),
                event: log("over"),
            },
            Change::Diagnostic {
                node: Some(one),
                diagnostic: Diagnostic::error("inside"),
            },
            Change::Diagnostic {
                node: Some(two),
                diagnostic: Diagnostic::warning("over"),
            },
        ] {
            record.apply(change, now);
        }

        let described = record.finish(now.checked_add(Duration::from_secs(1)).unwrap());

        let nodes = described.nodes.iter();
        let nodes = nodes.map(|n| (n.node.id, &n.outcome, n.took.as_secs()));

        let expected = [
            (one, &Outcome::Cancelled, 1),
            (two, &Outcome::Ok, 0),
            (step, &skipped, 0),
        ];

        assert_eq!(nodes.collect::<Vec<_>>(), expected);
        assert_eq!(described.groups.len(), 1);
        assert_eq!(described.groups[0].group.tasks.ended(), 2);
        assert_eq!(described.outside, [outside]);

        let logs = [
            (Some(step), log("inside")),
            (None, log("outside")),
            (None, log("unknown")),
            (None, log("over")),
        ];

        assert_eq!(described.logs, logs);

        let diagnostics = [
            (Some(one), Diagnostic::error("inside")),
            (None, Diagnostic::warning("over")),
        ];

        assert_eq!(described.diagnostics, diagnostics);
    }
}
