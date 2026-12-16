//! What is running.

use std::iter;
use std::time::Duration;

use super::{
    Change, Failure, Feedback, GroupId, Invocation, NodeId, Outcome, ProgramId, Progress, Route,
    Warning,
};
use crate::diagnostic::Severity;
use crate::program::Exit;

/// How many tasks of a group, or steps of a task or step, there have been.
///
/// Only the steps right below a task or step are counted, and not those nested
/// in them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) started: u64,
    pub(crate) ok: u64,
    pub(crate) failed: u64,
    pub(crate) skipped: u64,
    pub(crate) cancelled: u64,
}

impl Tally {
    pub(crate) fn ended(&self) -> u64 {
        self.ok
            .saturating_add(self.failed)
            .saturating_add(self.skipped)
            .saturating_add(self.cancelled)
    }

    pub(crate) fn running(&self) -> u64 {
        self.started.saturating_sub(self.ended())
    }

    fn start(&mut self) {
        self.started = self.started.saturating_add(1);
    }

    fn add(&mut self, other: &Self) {
        for (count, other) in [
            (&mut self.started, other.started),
            (&mut self.ok, other.ok),
            (&mut self.failed, other.failed),
            (&mut self.skipped, other.skipped),
            (&mut self.cancelled, other.cancelled),
        ] {
            *count = count.saturating_add(other);
        }
    }

    fn end(&mut self, outcome: &Outcome) {
        let count = match outcome {
            Outcome::Ok => &mut self.ok,
            Outcome::Failed(..) => &mut self.failed,
            Outcome::Skipped { .. } => &mut self.skipped,
            Outcome::Cancelled => &mut self.cancelled,
        };

        *count = count.saturating_add(1);
    }
}

/// How many diagnostics there were.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) errors: u64,
    pub(crate) warnings: u64,
}

impl Found {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn add(&mut self, severity: Severity) {
        let count = match severity {
            Severity::Error => &mut self.errors,
            Severity::Warning => &mut self.warnings,
        };

        *count = count.saturating_add(1);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Group {
    pub(crate) id: GroupId,
    /// The task or step it was started in. Its tasks are then steps of that.
    pub(crate) parent: Option<NodeId>,
    pub(crate) name: String,
    /// As it was told, so there can be more tasks than this.
    pub(crate) total: Option<u64>,
    /// Since the start of the run, as is every point in time.
    pub(crate) started: Duration,
    pub(crate) tasks: Tally,
    /// By its tasks, and outside of any task while it was the last one started.
    /// Only known if it has no parent.
    pub(crate) found: Found,
}

impl Group {
    /// How many tasks have not started, if the total is known. Once the group
    /// is over they never will.
    pub(crate) fn waiting(&self) -> Option<u64> {
        Some(self.total?.saturating_sub(self.tasks.started))
    }
}

/// What sets a task or step apart from others.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Kind {
    #[default]
    Ordinary,
    /// A task which keeps running.
    Watch(Watch),
    /// A step of a watch.
    Build {
        /// Why it was started.
        trigger: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Watch {
    /// Where it can be reached, each address once.
    pub(crate) addresses: Vec<String>,
    /// What it looks for changes in, each path once.
    pub(crate) paths: Vec<String>,
    /// What it passes on, each route once.
    pub(crate) routes: Vec<Route>,
    /// Whether it said that it waits for changes.
    pub(crate) waiting: bool,
    /// Whether a build was started because of something.
    pub(crate) rebuilt: bool,
    pub(crate) builds: Tally,
    /// Whether the last build failed, not counting those which were skipped or
    /// cancelled.
    pub(crate) failed: bool,
}

impl Watch {
    pub(crate) fn is_up(&self) -> bool {
        self.waiting || !self.addresses.is_empty()
    }

    /// Whether it is known to wait for changes. Saying where it can be reached
    /// is not enough, since it may only serve what it built once.
    pub(crate) fn is_waiting(&self) -> bool {
        self.waiting || self.rebuilt
    }

    fn end_build(&mut self, outcome: &Outcome) {
        self.builds.end(outcome);

        match outcome {
            Outcome::Ok => self.failed = false,
            Outcome::Failed(..) => self.failed = true,
            Outcome::Skipped { .. } | Outcome::Cancelled => {}
        }
    }
}

/// A task or step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    pub(crate) id: NodeId,
    pub(crate) kind: Kind,
    /// The outermost group it is in.
    pub(crate) group: GroupId,
    /// The group it is a task of, if that was started in a task or step. It is
    /// then also a step of that.
    pub(crate) nested_in: Option<GroupId>,
    /// What it is a step of, or `None` for a task.
    pub(crate) parent: Option<NodeId>,
    /// The task it is a part of, which is itself for a task.
    pub(crate) task_id: NodeId,
    pub(crate) task: String,
    /// The build it is a part of, which is itself for a build.
    pub(crate) build_id: Option<NodeId>,
    /// The names of the steps leading to it, ending with its own. Empty for a
    /// task.
    pub(crate) path: Vec<String>,
    pub(crate) started: Duration,
    pub(crate) activity: Option<String>,
    pub(crate) progress: Option<Progress>,
    /// Everything printed so far.
    pub(crate) output: Vec<u8>,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) notes: Vec<String>,
    pub(crate) hints: Vec<String>,
    pub(crate) result: Option<String>,
    pub(crate) steps: Tally,
    /// The tasks of groups started right in this, once those are over.
    pub(crate) tasks: Tally,
    /// How many tasks of those groups were never started.
    pub(crate) not_started: u64,
    /// By this and the steps in it.
    pub(crate) found: Found,
    /// The names of the steps leading to the one it was in when that was
    /// cancelled, if nothing was started since.
    pub(crate) cancelled_in: Option<Vec<String>>,
    /// The programs it ran which are over, in the order they ended.
    pub(crate) programs: Vec<EndedProgram>,
    /// The output and hints of steps in it which were cancelled, and the
    /// programs of those which printed something.
    pub(crate) cancelled_output: Vec<u8>,
    pub(crate) cancelled_programs: Vec<EndedProgram>,
    pub(crate) cancelled_hints: Vec<String>,
    /// Why this task or build is skipped, if it said so while it was running.
    skipped: Option<String>,
    /// The error it was cancelled with after an interrupt.
    pub(crate) cancelled_by: Option<Failure>,
    /// Whether a step did something, rather than being skipped or only having
    /// steps which were.
    ran: bool,
    /// Why steps in it were skipped, each reason once.
    reasons: Vec<String>,
    /// What steps in it failed with, as full as it is known.
    failures: Vec<Failure>,
}

impl Node {
    fn new(id: NodeId, group: GroupId, task: String, started: Duration) -> Self {
        Self {
            id,
            kind: Kind::Ordinary,
            group,
            nested_in: None,
            parent: None,
            task_id: id,
            task,
            build_id: None,
            path: Vec::new(),
            started,
            activity: None,
            progress: None,
            output: Vec::new(),
            warnings: Vec::new(),
            notes: Vec::new(),
            hints: Vec::new(),
            result: None,
            steps: Tally::default(),
            tasks: Tally::default(),
            not_started: 0,
            found: Found::default(),
            cancelled_in: None,
            programs: Vec::new(),
            cancelled_output: Vec::new(),
            cancelled_programs: Vec::new(),
            cancelled_hints: Vec::new(),
            skipped: None,
            cancelled_by: None,
            ran: false,
            reasons: Vec::new(),
            failures: Vec::new(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        self.path.last().unwrap_or(&self.task)
    }

    pub(crate) fn watch(&self) -> Option<&Watch> {
        match &self.kind {
            Kind::Watch(watch) => Some(watch),
            _ => None,
        }
    }

    /// Whether it had steps and all of them were skipped, nested ones included,
    /// and nothing was found.
    /// It can still have ended with [`Outcome::Ok`], while nothing was done.
    pub(crate) fn only_skipped(&self) -> bool {
        self.steps.ended() > 0 && !self.ran && self.result.is_none() && self.found.is_empty()
    }

    /// How it went if it ended with `outcome`, which is how it is counted: it was
    /// skipped if all of its steps were.
    pub(crate) fn settle(&self, outcome: &Outcome) -> Outcome {
        match outcome {
            Outcome::Ok if self.only_skipped() => Outcome::Skipped {
                reason: self.reasons.join(", "),
            },
            outcome => outcome.clone(),
        }
    }

    /// Put together why this failed with what steps in it failed with.
    fn fail(&mut self, failure: Option<&Failure>) -> Failed {
        let told = match failure {
            Some(failure) => find_told(failure, &self.failures),
            None => self.failures.len().checked_sub(1).map(|index| (index, 0)),
        };

        let inner = told.map(|(index, _)| self.failures.remove(index));

        let mut full = match (failure, &inner) {
            (Some(failure), _) => failure.clone(),
            (None, Some(inner)) => inner.clone(),
            (None, None) => Failure {
                message: self.result.clone().unwrap_or_default(),
                ..Failure::default()
            },
        };

        let inner = inner.iter().flat_map(|f| &f.hints);

        for hint in self.hints.iter().chain(&self.cancelled_hints).chain(inner) {
            push_once(&mut full.hints, hint);
        }

        let new = match told {
            Some((_, new)) => new,
            None => full.causes.len().saturating_add(1),
        };

        self.failures.push(full.clone());
        Failed { failure: full, new }
    }

    /// Take over what is left to tell about a step which ended with `outcome`.
    fn gather(&mut self, step: &mut Node, outcome: &Outcome) {
        match outcome {
            Outcome::Ok => {}
            Outcome::Failed(..) => self.failures.append(&mut step.failures),
            Outcome::Skipped { reason } => push_once(&mut self.reasons, reason),
            // NB: A step is also cancelled by an error which is passed on before
            // it was ended, and then what failed is around it.
            Outcome::Cancelled => {
                self.failures.append(&mut step.failures);
                self.cancelled_output.extend_from_slice(&step.output);
                self.cancelled_output.extend(&step.cancelled_output);

                for program in step.programs.iter().chain(&step.cancelled_programs) {
                    if !program.program.output.is_empty() {
                        self.cancelled_programs.push(program.clone());
                    }
                }

                self.cancelled_hints.extend_from_slice(&step.hints);
                self.cancelled_hints
                    .extend_from_slice(&step.cancelled_hints);

                if self.cancelled_in.is_none() {
                    let path = step.cancelled_in.as_ref().unwrap_or(&step.path);
                    self.cancelled_in = Some(path.clone());
                }
            }
        }
    }

    fn feedback(&mut self, feedback: Feedback) {
        match feedback {
            Feedback::Activity(activity) => self.activity = Some(activity),
            Feedback::Progress(progress) => self.progress = Some(progress),
            Feedback::ClearActivity => self.activity = None,
            Feedback::ClearProgress => self.progress = None,
            Feedback::Output(output) => self.output.extend(output),
            Feedback::Warning(warning) => self.warnings.push(warning),
            Feedback::Note(note) => self.notes.push(note),
            Feedback::Hint(hint) => self.hints.push(hint),
            Feedback::Result(result) => self.result = Some(result),
            Feedback::Interrupted(failure) => self.cancelled_by = Some(failure),
        }
    }
}

fn push_once(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|v| v == value) {
        values.push(value.to_owned());
    }
}

/// Look for a failure in `told` which `failure` was caused by, or which it is.
/// Gives its index, and how many messages `failure` has in front of it.
pub(crate) fn find_told(failure: &Failure, told: &[Failure]) -> Option<(usize, usize)> {
    let messages = messages(failure).collect::<Vec<_>>();

    told.iter().enumerate().rev().find_map(|(index, inner)| {
        let inner = self::messages(inner).collect::<Vec<_>>();

        if let Some(rest) = messages.strip_suffix(inner.as_slice()) {
            return Some((index, rest.len()));
        }

        // NB: A cause which the message before it ends with is left out of a
        // failure, so it has to be looked for in that message.
        let (first, causes) = inner.split_first()?;
        let rest = messages.strip_suffix(causes)?;
        let repeats = rest.last()?.strip_suffix(first)?.ends_with(": ");
        repeats.then_some((index, rest.len()))
    })
}

/// What a failure says, the outermost first.
pub(crate) fn messages(failure: &Failure) -> impl Iterator<Item = &str> {
    [&failure.message]
        .into_iter()
        .chain(&failure.causes)
        .map(String::as_str)
}

/// A program which was started in a task or step, or outside of one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Program {
    pub(crate) id: ProgramId,
    pub(crate) invocation: Invocation,
    /// The task or step which runs it.
    pub(crate) node: Option<NodeId>,
    /// The outermost group that is in.
    pub(crate) group: Option<GroupId>,
    /// The task, and the names of the steps leading to what runs it.
    pub(crate) task: Option<String>,
    pub(crate) path: Vec<String>,
    pub(crate) started: Duration,
    /// Everything it printed so far.
    pub(crate) output: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EndedProgram {
    pub(crate) program: Program,
    /// `None` if it wasn't told how, such as when it was cancelled.
    pub(crate) exit: Option<Exit>,
    pub(crate) took: Duration,
}

/// Something which is over, and no longer part of the state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ended {
    Node(Box<EndedNode>),
    Group(EndedGroup),
    /// It is also with the task or step which ran it, if that was running.
    Program(Box<EndedProgram>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EndedNode {
    pub(crate) node: Node,
    /// The group as it was right after this ended.
    pub(crate) group: Group,
    pub(crate) outcome: Outcome,
    /// Is there if it failed, also when `outcome` has nothing to say about it.
    pub(crate) failed: Option<Failed>,
    pub(crate) took: Duration,
}

/// Why something failed.
///
/// An error which is passed on ends everything it passes through, so most of it
/// was usually told by a step already.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Failed {
    /// As full as it is known, with the hints of the steps which failed with it.
    /// The message is empty if nothing is known.
    pub(crate) failure: Failure,
    /// How many of its messages, the outermost first, no step in it failed with.
    pub(crate) new: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EndedGroup {
    pub(crate) group: Group,
    pub(crate) took: Duration,
}

/// The groups, tasks and steps which are running.
///
/// What is over is handed out by [`State::apply`] and then forgotten, so this
/// doesn't grow with how much has been done.
#[derive(Debug, Default)]
pub(crate) struct State {
    /// In the order they were started, as are the nodes. A step therefore
    /// always comes after what it is a part of.
    groups: Vec<Group>,
    nodes: Vec<Node>,
    /// In the order they were started.
    programs: Vec<Program>,
    /// What was found while no group was running.
    found: Found,
}

impl State {
    /// Take in a change which arrived `now` after the start of the run, returning
    /// what is over because of it. What was cancelled along with something comes
    /// before it.
    ///
    /// Changes about something which isn't running are ignored, other than
    /// diagnostics, which are then outside of any task. Log events,
    /// feedback outside of a task, and what was printed are not part of the state.
    pub(crate) fn apply(&mut self, change: Change, now: Duration) -> Vec<Ended> {
        let mut ended = Vec::new();

        match change {
            Change::GroupStarted {
                id,
                parent,
                name,
                total,
            } => {
                let is_running = parent.is_none_or(|parent| self.node(parent).is_some());

                if is_running && self.group(id).is_none() {
                    self.groups.push(Group {
                        id,
                        parent,
                        name,
                        total,
                        started: now,
                        tasks: Tally::default(),
                        found: Found::default(),
                    });
                }
            }
            Change::GroupTotal { id, total } => {
                if let Some(group) = self.group_mut(id) {
                    group.total = Some(total);
                }
            }
            Change::GroupEnded { id } => self.end_group(id, now, &mut ended),
            Change::TaskStarted { id, group, name } => self.start_task(id, group, name, now),
            Change::StepStarted { id, parent, name } => {
                self.start_step(id, parent, name, Kind::Ordinary, now);
            }
            Change::WatchStarted { id, group, name } => {
                if self.node(id).is_none() {
                    self.start_task(id, group, name, now);

                    if let Some(node) = self.node_mut(id) {
                        node.kind = Kind::Watch(Watch::default());
                    }
                }
            }
            Change::BuildStarted {
                id,
                watch,
                name,
                trigger,
            } => {
                if let Some(Kind::Watch(state)) = self.node_mut(watch).map(|n| &mut n.kind) {
                    state.rebuilt |= trigger.is_some();
                    self.start_step(id, watch, name, Kind::Build { trigger }, now);
                }
            }
            Change::Up { id, address } => {
                if let Some(Kind::Watch(watch)) = self.node_mut(id).map(|n| &mut n.kind) {
                    match address {
                        Some(address) => push_once(&mut watch.addresses, &address),
                        None => watch.waiting = true,
                    }
                }
            }
            Change::Watching { id, paths } => {
                if let Some(Kind::Watch(watch)) = self.node_mut(id).map(|n| &mut n.kind) {
                    for path in paths {
                        push_once(&mut watch.paths, &path);
                    }
                }
            }
            Change::Forwarding { id, route } => {
                if let Some(Kind::Watch(watch)) = self.node_mut(id).map(|n| &mut n.kind)
                    && !watch.routes.contains(&route)
                {
                    watch.routes.push(route);
                }
            }
            Change::TaskSkipped { node, reason } => {
                let task = self.task_of(node);

                if let Some(task) = task.and_then(|id| self.node_mut(id)) {
                    task.skipped = Some(reason);
                }
            }
            Change::Ended { id, outcome, took } => {
                self.end_node(id, outcome, took, now, &mut ended);
            }
            Change::Feedback { node, feedback } => {
                if let Some(node) = node.and_then(|id| self.node_mut(id)) {
                    node.feedback(feedback);
                }
            }
            Change::Diagnostic { node, diagnostic } => self.found(node, diagnostic.severity),
            Change::ProgramStarted {
                id,
                node,
                invocation,
            } => self.start_program(id, node, invocation, now),
            Change::ProgramOutput { id, output } => {
                if let Some(program) = self.programs.iter_mut().find(|p| p.id == id) {
                    program.output.extend(output);
                }
            }
            Change::ProgramEnded { id, exit } => ended.extend(self.end_program(id, exit, now)),
            Change::Log { .. } | Change::Printed { .. } => {}
        }

        ended
    }

    /// End every group which is still running.
    pub(crate) fn end_all(&mut self, now: Duration) -> Vec<Ended> {
        let mut ended = Vec::new();

        for id in self.groups().map(|g| g.id).collect::<Vec<_>>() {
            self.end_group(id, now, &mut ended);
        }

        for id in self.programs.iter().map(|p| p.id).collect::<Vec<_>>() {
            ended.extend(self.end_program(id, None, now));
        }

        ended
    }

    /// Take what was found while no group was running.
    pub(crate) fn take_found(&mut self) -> Found {
        std::mem::take(&mut self.found)
    }

    fn found(&mut self, mut node: Option<NodeId>, severity: Severity) {
        let mut group = self.groups().last().map(|g| g.id);

        while let Some(next) = node.and_then(|id| self.node_mut(id)) {
            next.found.add(severity);
            group = Some(next.group);
            node = next.parent;

            // What one build found is not there anymore in the next, so a watch
            // has no count of it.
            if let Kind::Build { .. } = &next.kind {
                return;
            }
        }

        match group.and_then(|id| self.group_mut(id)) {
            Some(group) => group.found.add(severity),
            None => self.found.add(severity),
        }
    }

    /// The groups which are running, in the order they were started. Those in a
    /// task or step are only given by [`State::groups_in`].
    pub(crate) fn groups(&self) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(|g| g.parent.is_none())
    }

    /// The groups which were started right in a task or step and are running.
    pub(crate) fn groups_in(&self, node: NodeId) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(move |g| g.parent == Some(node))
    }

    /// The tasks and steps running in a group which isn't in another one, in the
    /// order they were started.
    pub(crate) fn nodes(&self, group: GroupId) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(move |n| n.group == group)
    }

    pub(crate) fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub(crate) fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub(crate) fn program(&self, id: ProgramId) -> Option<&Program> {
        self.programs.iter().find(|p| p.id == id)
    }

    /// The programs which `node` runs, in the order they were started.
    pub(crate) fn programs_in(&self, node: NodeId) -> impl Iterator<Item = &Program> {
        self.programs.iter().filter(move |p| p.node == Some(node))
    }

    /// Whether a step of `id` failed with `failure` already, or with what caused
    /// it.
    pub(crate) fn is_told(&self, id: NodeId, failure: &Failure) -> bool {
        self.node(id)
            .is_some_and(|node| find_told(failure, &node.failures).is_some())
    }

    fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    fn start_task(&mut self, id: NodeId, group: GroupId, name: String, now: Duration) {
        if self.node(id).is_some() {
            return;
        }

        let Some(group) = self.group_mut(group) else {
            return;
        };

        group.tasks.start();
        let group = (group.id, group.parent);

        match group {
            (group, None) => self.nodes.push(Node::new(id, group, name, now)),
            (group, Some(parent)) => {
                self.start_step(id, parent, name, Kind::Ordinary, now);

                if let Some(node) = self.node_mut(id) {
                    node.nested_in = Some(group);
                }
            }
        }
    }

    /// The innermost task or build which `node` is or is a step of.
    fn task_of(&self, node: NodeId) -> Option<NodeId> {
        let parent = |node: &&Node| self.node(node.parent?);

        iter::successors(self.node(node), parent)
            .find(|n| n.parent.is_none() || n.nested_in.is_some() || n.build_id == Some(n.id))
            .map(|n| n.id)
    }

    fn start_step(&mut self, id: NodeId, parent: NodeId, name: String, kind: Kind, now: Duration) {
        if self.node(id).is_some() {
            return;
        }

        if let Some(parent) = self.node_mut(parent) {
            parent.steps.start();
            parent.cancelled_in = None;
            let mut node = Node::new(id, parent.group, parent.task.clone(), now);
            node.parent = Some(parent.id);
            node.task_id = parent.task_id;

            node.build_id = match &kind {
                Kind::Build { .. } => Some(id),
                _ => parent.build_id,
            };

            node.kind = kind;
            node.path.clone_from(&parent.path);
            node.path.push(name);
            self.nodes.push(node);
        }
    }

    fn start_program(
        &mut self,
        id: ProgramId,
        node: Option<NodeId>,
        invocation: Invocation,
        now: Duration,
    ) {
        if self.programs.iter().any(|p| p.id == id) {
            return;
        }

        let mut program = Program {
            id,
            invocation,
            node,
            group: None,
            task: None,
            path: Vec::new(),
            started: now,
            output: Vec::new(),
        };

        if let Some(node) = node {
            let Some(node) = self.node(node) else {
                return;
            };

            program.group = Some(node.group);
            program.task = Some(node.task.clone());
            program.path.clone_from(&node.path);
        }

        self.programs.push(program);
    }

    fn end_program(&mut self, id: ProgramId, exit: Option<Exit>, now: Duration) -> Option<Ended> {
        let index = self.programs.iter().position(|p| p.id == id)?;
        let program = self.programs.remove(index);
        let took = now.saturating_sub(program.started);
        let ended = EndedProgram {
            program,
            exit,
            took,
        };

        if let Some(node) = ended.program.node.and_then(|id| self.node_mut(id)) {
            node.programs.push(ended.clone());
        }

        Some(Ended::Program(Box::new(ended)))
    }

    /// Cancel the programs which `node` still runs.
    fn end_programs_in(&mut self, node: NodeId, now: Duration, ended: &mut Vec<Ended>) {
        let programs = self.programs_in(node).map(|p| p.id).collect::<Vec<_>>();

        for id in programs {
            ended.extend(self.end_program(id, None, now));
        }
    }

    fn end_group(&mut self, id: GroupId, now: Duration, ended: &mut Vec<Ended>) {
        let tasks = self
            .nodes
            .iter()
            .filter(|n| n.nested_in == Some(id) || (n.group == id && n.parent.is_none()))
            .map(|n| n.id)
            .collect::<Vec<_>>();

        for task in tasks {
            self.end_node(task, Outcome::Cancelled, None, now, ended);
        }

        ended.extend(self.take_group(id, now));
    }

    /// Take out a group which has no task running in it.
    fn take_group(&mut self, id: GroupId, now: Duration) -> Option<Ended> {
        let index = self.groups.iter().position(|g| g.id == id)?;
        let group = self.groups.remove(index);

        if let Some(parent) = group.parent.and_then(|id| self.node_mut(id))
            && parent.watch().is_none()
        {
            let not_started = group.waiting().unwrap_or_default();
            parent.tasks.add(&group.tasks);
            parent.not_started = parent.not_started.saturating_add(not_started);
        }

        let took = now.saturating_sub(group.started);
        Some(Ended::Group(EndedGroup { group, took }))
    }

    /// End a task or step, after cancelling the steps and ending the groups which
    /// are still running in it.
    fn end_node(
        &mut self,
        id: NodeId,
        outcome: Outcome,
        took: Option<Duration>,
        now: Duration,
        ended: &mut Vec<Ended>,
    ) {
        let mut inside = vec![id];

        for node in &self.nodes {
            if node.parent.is_some_and(|parent| inside.contains(&parent)) {
                inside.push(node.id);
            }
        }

        // Backwards, so that each ends before what it is a part of.
        for step in inside.into_iter().skip(1).rev() {
            self.take_groups_in(step, now, ended);
            self.end_programs_in(step, now, ended);
            ended.extend(self.take_node(step, Outcome::Cancelled, None, now));
        }

        self.take_groups_in(id, now, ended);
        self.end_programs_in(id, now, ended);
        ended.extend(self.take_node(id, outcome, took, now));
    }

    fn take_groups_in(&mut self, node: NodeId, now: Duration, ended: &mut Vec<Ended>) {
        for group in self.groups_in(node).map(|g| g.id).collect::<Vec<_>>() {
            ended.extend(self.take_group(group, now));
        }
    }

    /// Take out a task or step which has nothing running in it.
    fn take_node(
        &mut self,
        id: NodeId,
        outcome: Outcome,
        took: Option<Duration>,
        now: Duration,
    ) -> Option<Ended> {
        let index = self.nodes.iter().position(|n| n.id == id)?;
        let mut node = self.nodes.remove(index);

        let outcome = match (outcome, node.skipped.take()) {
            (Outcome::Ok, Some(reason)) => Outcome::Skipped { reason },
            (outcome, _) => outcome,
        };

        let settled = node.settle(&outcome);

        let failed = match &outcome {
            Outcome::Failed(failure) => Some(node.fail(failure.as_ref())),
            _ => None,
        };

        if let Some(parent) = node.parent.and_then(|id| self.node_mut(id)) {
            parent.steps.end(&settled);

            if let Kind::Watch(watch) = &mut parent.kind {
                if let Kind::Build { .. } = &node.kind {
                    watch.end_build(&settled);
                }

                // NB: There is no end to what is run in a watch, so nothing is
                // gathered from it but the last error, which can be passed on.
                parent.ran = true;
                parent.failures.clear();

                if !matches!(settled, Outcome::Ok | Outcome::Skipped { .. }) {
                    parent.failures.append(&mut node.failures);
                }
            } else {
                parent.ran |= !matches!(settled, Outcome::Skipped { .. });
                parent.gather(&mut node, &settled);
            }
        }

        if let Some(group) = node.nested_in.and_then(|id| self.group_mut(id)) {
            group.tasks.end(&settled);
        }

        let group = self.group_mut(node.group)?;

        if node.parent.is_none() {
            group.tasks.end(&settled);
        }

        let group = group.clone();
        let took = took.unwrap_or_else(|| now.saturating_sub(node.started));

        Some(Ended::Node(Box::new(EndedNode {
            node,
            group,
            outcome,
            failed,
            took,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Failure, Ids, Level, LogEvent, Unit};
    use super::*;

    /// A state where time only passes when told to.
    struct Run {
        state: State,
        ids: Ids,
        now: Duration,
    }

    impl Run {
        fn new() -> Self {
            Self {
                state: State::default(),
                ids: Ids::default(),
                now: Duration::ZERO,
            }
        }

        fn wait(&mut self, millis: u64) {
            self.now = self.now.checked_add(Duration::from_millis(millis)).unwrap();
        }

        fn apply(&mut self, change: Change) -> Vec<Ended> {
            self.state.apply(change, self.now)
        }

        fn group(&mut self, name: &str, total: Option<u64>) -> GroupId {
            let id = self.ids.group();
            let name = name.to_owned();
            self.group_in(None, id, name, total);
            id
        }

        fn group_in(
            &mut self,
            parent: Option<NodeId>,
            id: GroupId,
            name: String,
            total: Option<u64>,
        ) {
            let change = Change::GroupStarted {
                id,
                parent,
                name,
                total,
            };

            assert_eq!(self.apply(change), []);
        }

        fn task(&mut self, group: GroupId, name: &str) -> NodeId {
            let id = self.ids.node();
            let name = name.to_owned();
            assert_eq!(self.apply(Change::TaskStarted { id, group, name }), []);
            id
        }

        fn step(&mut self, parent: NodeId, name: &str) -> NodeId {
            let id = self.ids.node();
            let name = name.to_owned();
            assert_eq!(self.apply(Change::StepStarted { id, parent, name }), []);
            id
        }

        fn tell(&mut self, node: NodeId, feedback: Feedback) {
            let node = Some(node);
            assert_eq!(self.apply(Change::Feedback { node, feedback }), []);
        }

        fn end(&mut self, id: NodeId, outcome: Outcome) -> Vec<Ended> {
            self.apply(Change::Ended {
                id,
                outcome,
                took: None,
            })
        }

        /// End something which has nothing running in it.
        fn end_one(&mut self, id: NodeId, outcome: Outcome) -> EndedNode {
            let mut ended = self.end(id, outcome);
            assert_eq!(ended.len(), 1);

            match ended.remove(0) {
                Ended::Node(node) => *node,
                ended => panic!("{ended:?}"),
            }
        }

        fn active(&self, group: GroupId) -> Vec<&str> {
            let nodes = self.state.nodes(group);
            let active = nodes.filter(|n| n.steps.running() == 0);
            active.map(Node::name).collect()
        }
    }

    fn skipped() -> Outcome {
        Outcome::Skipped {
            reason: String::from("not needed"),
        }
    }

    /// What ended, how, and after how many milliseconds.
    fn told(ended: &[Ended]) -> Vec<(&str, Option<&Outcome>, u128)> {
        ended
            .iter()
            .map(|ended| match ended {
                Ended::Node(n) => (n.node.name(), Some(&n.outcome), n.took.as_millis()),
                Ended::Group(g) => (g.group.name.as_str(), None, g.took.as_millis()),
                Ended::Program(p) => (
                    p.program.invocation.program.as_str(),
                    None,
                    p.took.as_millis(),
                ),
            })
            .collect()
    }

    #[test]
    fn several_groups() {
        let mut run = Run::new();
        let a = run.group("a", Some(3));
        let b = run.group("b", None);
        let one = run.task(a, "one");
        run.task(b, "two");
        run.task(a, "three");

        let names = |run: &Run| {
            let groups = run.state.groups();
            groups.map(|g| g.name.clone()).collect::<Vec<_>>()
        };

        assert_eq!(names(&run), ["a", "b"]);
        assert_eq!(run.active(a), ["one", "three"]);
        assert_eq!(run.active(b), ["two"]);

        let ended = run.end_one(one, Outcome::Ok);
        assert_eq!(ended.group.tasks.ended(), 1);
        assert_eq!(ended.group.tasks.running(), 1);
        assert_eq!(ended.group.waiting(), Some(1));

        run.apply(Change::GroupEnded { id: a });
        assert_eq!(names(&run), ["b"]);
        assert_eq!(run.active(a), [""; 0]);
        assert_eq!(run.active(b), ["two"]);
    }

    fn program(run: &mut Run, node: Option<NodeId>, name: &str) -> ProgramId {
        let id = run.ids.program();

        let invocation = Invocation {
            program: name.to_owned(),
            args: Vec::new(),
            host: None,
            importance: super::super::Importance::Ordinary,
        };

        let started = Change::ProgramStarted {
            id,
            node,
            invocation,
        };

        assert_eq!(run.apply(started), []);
        id
    }

    #[test]
    fn programs_end_with_what_runs_them() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let step = run.step(task, "step");
        let done = program(&mut run, Some(step), "done");
        let printed = program(&mut run, Some(step), "printed");
        program(&mut run, Some(step), "quiet");
        let outside = program(&mut run, None, "outside");
        let unknown = run.ids.node();
        let ignored = program(&mut run, Some(unknown), "ignored");
        assert!(run.state.program(ignored).is_none());

        run.wait(100);
        let output = b"printed\n".to_vec();
        run.apply(Change::ProgramOutput {
            id: printed,
            output,
        });
        let exit = Some(Exit::Code(0));
        let ended = run.apply(Change::ProgramEnded { id: done, exit });
        assert_eq!(told(&ended), [("done", None, 100)]);

        // The task fails, which cancels the step and what it runs.
        run.wait(100);
        let ended = run.end(task, Outcome::Failed(None));
        let names = [("printed", None, 200), ("quiet", None, 200)];
        assert_eq!(told(&ended)[..2], names);

        let [.., Ended::Node(step), Ended::Node(task)] = &ended[..] else {
            panic!("{ended:?}");
        };

        let exits = step.node.programs.iter().map(|p| p.exit);
        assert_eq!(exits.collect::<Vec<_>>(), [exit, None, None]);

        let cancelled = task.node.cancelled_programs.iter();
        let cancelled = cancelled.map(|p| p.program.invocation.program.as_str());
        assert_eq!(cancelled.collect::<Vec<_>>(), ["printed"]);

        assert!(run.state.program(outside).is_some());
        let ended = run.state.end_all(run.now);
        assert_eq!(told(&ended), [("group", None, 200), ("outside", None, 200)]);
    }

    #[test]
    fn totals_can_be_wrong_or_unknown() {
        let mut run = Run::new();
        let id = run.group("group", None);
        run.task(id, "one");
        run.task(id, "two");
        assert_eq!(run.state.group(id).unwrap().waiting(), None);

        run.apply(Change::GroupTotal { id, total: 5 });
        assert_eq!(run.state.group(id).unwrap().waiting(), Some(3));

        run.apply(Change::GroupTotal { id, total: 1 });
        assert_eq!(run.state.group(id).unwrap().waiting(), Some(0));
    }

    #[test]
    fn steps_nest() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        assert_eq!(run.active(group), ["task"]);

        let outer = run.step(task, "outer");
        let inner = run.step(outer, "inner");
        assert_eq!(run.active(group), ["inner"]);
        assert_eq!(run.state.nodes(group).count(), 3);

        let node = run.state.node(inner).unwrap();
        assert_eq!(node.task, "task");
        assert_eq!(node.path, ["outer", "inner"]);

        let ended = run.end_one(inner, Outcome::Ok);
        // Only tasks are counted by the group.
        assert_eq!(ended.group.tasks.ended(), 0);
        assert_eq!(run.active(group), ["outer"]);

        let ended = run.end_one(outer, Outcome::Ok);
        assert_eq!(ended.node.steps.ok, 1);
        assert_eq!(run.active(group), ["task"]);
    }

    #[test]
    fn activity_and_progress_are_cleared_by_themselves() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");

        let progress = Progress {
            unit: Unit::Items,
            done: 1,
            total: Some(2),
        };

        run.tell(task, Feedback::Activity(String::from("file")));
        run.tell(task, Feedback::Progress(progress));
        run.tell(task, Feedback::ClearActivity);

        let node = run.state.node(task).unwrap();
        assert_eq!(node.activity, None);
        assert_eq!(node.progress, Some(progress));

        run.tell(task, Feedback::Activity(String::from("other")));
        run.tell(task, Feedback::ClearProgress);

        let node = run.state.node(task).unwrap();
        assert_eq!(node.activity.as_deref(), Some("other"));
        assert_eq!(node.progress, None);
    }

    #[test]
    fn feedback_is_kept_until_the_end() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");

        let progress = |done| Progress {
            unit: Unit::Bytes,
            done,
            total: Some(10),
        };

        for feedback in [
            Feedback::Activity(String::from("first")),
            Feedback::Activity(String::from("second")),
            Feedback::Progress(progress(1)),
            Feedback::Progress(progress(12)),
            Feedback::Output(b"half a ".to_vec()),
            Feedback::Output(b"line\n".to_vec()),
            Feedback::Warning(Warning::new("w1")),
            Feedback::Warning(Warning::new("w2")),
            Feedback::Note(String::from("n1")),
            Feedback::Note(String::from("n2")),
            Feedback::Hint(String::from("h1")),
            Feedback::Hint(String::from("h2")),
            Feedback::Result(String::from("1 file")),
            Feedback::Result(String::from("2 files")),
        ] {
            run.tell(task, feedback);
        }

        let node = run.state.node(task).unwrap().clone();
        assert_eq!(node.activity.as_deref(), Some("second"));
        assert_eq!(node.progress, Some(progress(12)));
        assert_eq!(node.output, b"half a line\n");
        assert_eq!(node.warnings, ["w1", "w2"].map(Warning::new));
        assert_eq!(node.notes, ["n1", "n2"]);
        assert_eq!(node.hints, ["h1", "h2"]);
        assert_eq!(node.result.as_deref(), Some("2 files"));

        assert_eq!(run.end_one(task, Outcome::Ok).node, node);
    }

    #[test]
    fn outcomes_are_counted() {
        let mut run = Run::new();
        let group = run.group("group", Some(5));

        let outcomes = [
            Outcome::Ok,
            Outcome::Ok,
            Outcome::Failed(Some(Failure::default())),
            skipped(),
            Outcome::Cancelled,
        ];

        for outcome in outcomes {
            let task = run.task(group, "task");
            assert_eq!(run.end_one(task, outcome.clone()).outcome, outcome);
        }

        let expected = Tally {
            started: 5,
            ok: 2,
            failed: 1,
            skipped: 1,
            cancelled: 1,
        };

        assert_eq!(run.state.group(group).unwrap().tasks, expected);
    }

    #[test]
    fn time_is_from_start_to_end_unless_told() {
        let mut run = Run::new();
        let group = run.group("group", None);
        run.wait(100);
        let task = run.task(group, "task");
        let step = run.step(task, "step");
        run.wait(20);

        let ended = run.apply(Change::Ended {
            id: step,
            outcome: Outcome::Ok,
            took: Some(Duration::from_millis(7)),
        });

        assert_eq!(told(&ended), [("step", Some(&Outcome::Ok), 7)]);

        let ended = run.end(task, Outcome::Ok);
        assert_eq!(told(&ended), [("task", Some(&Outcome::Ok), 20)]);

        let ended = run.apply(Change::GroupEnded { id: group });
        assert_eq!(told(&ended), [("group", None, 120)]);
    }

    #[test]
    fn time_can_go_backwards() {
        let mut run = Run::new();
        let before = run.now;
        run.wait(10);
        let group = run.group("group", None);
        let task = run.task(group, "task");
        run.now = before;
        assert_eq!(run.end_one(task, Outcome::Ok).took, Duration::ZERO);
    }

    #[test]
    fn steps_left_running_are_cancelled() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let other = run.task(group, "other");
        let outer = run.step(task, "outer");
        run.step(other, "kept");
        run.step(outer, "inner");
        run.step(task, "beside");

        let ended = run.end(task, Outcome::Ok);

        let expected = [
            ("beside", Some(&Outcome::Cancelled), 0),
            ("inner", Some(&Outcome::Cancelled), 0),
            ("outer", Some(&Outcome::Cancelled), 0),
            ("task", Some(&Outcome::Ok), 0),
        ];

        assert_eq!(told(&ended), expected);

        let Some(Ended::Node(task)) = ended.last() else {
            panic!("{ended:?}");
        };

        assert_eq!(task.node.steps.cancelled, 2);
        assert_eq!(task.group.tasks.running(), 1);
        assert_eq!(run.active(group), ["kept"]);
    }

    #[test]
    fn tasks_left_running_are_cancelled() {
        let mut run = Run::new();
        let id = run.group("group", Some(4));
        let one = run.task(id, "one");
        run.task(id, "two");
        run.step(one, "step");
        run.wait(5);

        let ended = run.apply(Change::GroupEnded { id });

        let expected = [
            ("step", Some(&Outcome::Cancelled), 5),
            ("one", Some(&Outcome::Cancelled), 5),
            ("two", Some(&Outcome::Cancelled), 5),
            ("group", None, 5),
        ];

        assert_eq!(told(&ended), expected);

        let Some(Ended::Group(group)) = ended.last() else {
            panic!("{ended:?}");
        };

        assert_eq!(group.group.tasks.cancelled, 2);
        assert_eq!(group.group.waiting(), Some(2));
        assert_eq!(run.state.groups().count(), 0);
        assert!(run.state.nodes.is_empty());
    }

    #[test]
    fn only_skipped_is_seen_through_nesting() {
        let mut run = Run::new();
        let group = run.group("group", None);

        let task = run.task(group, "skipped");
        let outer = run.step(task, "outer");
        let inner = run.step(outer, "inner");
        run.end(inner, skipped());
        assert!(run.end_one(outer, Outcome::Ok).node.only_skipped());
        let ended = run.end_one(task, Outcome::Ok);
        assert!(ended.node.only_skipped());
        assert_eq!(ended.outcome, Outcome::Ok);
        assert_eq!(ended.node.settle(&ended.outcome), skipped());
        assert_eq!(ended.group.tasks.skipped, 1);

        for outcome in [Outcome::Ok, Outcome::Failed(None), Outcome::Cancelled] {
            let task = run.task(group, "ran");
            let step = run.step(task, "a");
            run.end(step, skipped());
            let step = run.step(task, "b");
            run.end(step, outcome);
            assert!(!run.end_one(task, Outcome::Ok).node.only_skipped());
        }

        let task = run.task(group, "with a result");
        let step = run.step(task, "a");
        run.end(step, skipped());
        run.tell(task, Feedback::Result(String::from("2 files")));
        assert!(!run.end_one(task, Outcome::Ok).node.only_skipped());

        let task = run.task(group, "without steps");
        assert!(!run.end_one(task, Outcome::Ok).node.only_skipped());
    }

    #[test]
    fn a_task_is_skipped_from_within() {
        let skip = |run: &mut Run, node: NodeId, reason: &str| {
            let reason = reason.to_owned();
            assert_eq!(run.apply(Change::TaskSkipped { node, reason }), []);
        };

        let mut run = Run::new();
        let group = run.group("group", None);

        let task = run.task(group, "from a step");
        let outer = run.step(task, "outer");
        let inner = run.step(outer, "inner");
        skip(&mut run, task, "first");
        skip(&mut run, inner, "not needed");
        assert_eq!(run.end_one(inner, Outcome::Ok).outcome, Outcome::Ok);
        assert_eq!(run.end_one(outer, Outcome::Ok).outcome, Outcome::Ok);
        skip(&mut run, outer, "too late");
        let ended = run.end_one(task, Outcome::Ok);
        assert_eq!(ended.outcome, skipped());
        assert_eq!(ended.group.tasks.skipped, 1);
        assert_eq!(ended.group.tasks.ended(), 1);

        for outcome in [Outcome::Failed(None), Outcome::Cancelled] {
            let task = run.task(group, "ended otherwise");
            skip(&mut run, task, "not needed");
            assert_eq!(run.end_one(task, outcome.clone()).outcome, outcome);
        }

        let task = run.task(group, "another");
        let step = run.step(task, "step");
        let id = run.ids.group();
        run.group_in(Some(step), id, String::from("inner"), None);
        let nested = run.task(id, "nested");
        let inner = run.step(nested, "step");
        skip(&mut run, inner, "not needed");
        assert_eq!(run.end_one(inner, Outcome::Ok).outcome, Outcome::Ok);
        assert_eq!(run.end_one(nested, Outcome::Ok).outcome, skipped());
        assert_eq!(run.state.group(id).unwrap().tasks.skipped, 1);
        run.apply(Change::GroupEnded { id });
        assert_eq!(run.end_one(step, Outcome::Ok).outcome, Outcome::Ok);
        assert_eq!(run.end_one(task, Outcome::Ok).outcome, Outcome::Ok);

        let watch = run.ids.node();
        let name = String::from("serve");
        let id = watch;
        run.apply(Change::WatchStarted { id, group, name });

        let build = run.ids.node();
        run.apply(Change::BuildStarted {
            id: build,
            watch,
            name: String::from("build"),
            trigger: None,
        });

        let step = run.step(build, "step");
        skip(&mut run, step, "not needed");
        assert_eq!(run.end_one(step, Outcome::Ok).outcome, Outcome::Ok);
        assert_eq!(run.end_one(build, Outcome::Ok).outcome, skipped());
        assert_eq!(run.end_one(watch, Outcome::Ok).outcome, Outcome::Ok);
    }

    fn failure(messages: &[&str], hints: &[&str]) -> Failure {
        let mut messages = messages.iter().map(|m| (*m).to_owned());

        Failure {
            message: messages.next().unwrap(),
            causes: messages.collect(),
            hints: hints.iter().map(|h| (*h).to_owned()).collect(),
        }
    }

    #[test]
    fn a_failure_which_is_passed_on_is_known() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let outer = run.step(task, "outer");
        let dropped = run.step(outer, "dropped");
        let inner = run.step(dropped, "inner");

        let mut fail = |id, messages: &[&str], hints: &[&str]| {
            let outcome = Outcome::Failed(Some(failure(messages, hints)));
            let failed = run.end(id, outcome).into_iter().find_map(|e| match e {
                Ended::Node(n) if n.node.id == id => n.failed,
                _ => None,
            });
            let failed = failed.unwrap();
            (failed.failure, failed.new)
        };

        let told = fail(inner, &["b", "c"], &["h1"]);
        assert_eq!(told, (failure(&["b", "c"], &["h1"]), 2));

        // This cancels the step in between.
        let told = fail(outer, &["a", "b", "c"], &["h2"]);
        assert_eq!(told, (failure(&["a", "b", "c"], &["h2", "h1"]), 1));

        let ended = run.end_one(task, Outcome::Failed(None)).failed.unwrap();
        assert_eq!(ended.new, 0);
        assert_eq!(ended.failure, failure(&["a", "b", "c"], &["h2", "h1"]));
    }

    #[test]
    fn finding_what_was_told() {
        let told = [failure(&["b", "c"], &[]), failure(&["x"], &[])];

        for (messages, expected) in [
            (&["b", "c"][..], Some((0, 0))),
            (&["a", "b", "c"], Some((0, 1))),
            (&["a: b", "c"], Some((0, 1))),
            (&["a: x"], Some((1, 1))),
            (&["c"], None),
            (&["ab", "c"], None),
            (&["b", "c", "d"], None),
        ] {
            assert_eq!(find_told(&failure(messages, &[]), &told), expected);
        }
    }

    #[test]
    fn failures_which_were_dealt_with_are_forgotten() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let outer = run.step(task, "outer");
        let inner = run.step(outer, "inner");
        run.end(inner, Outcome::Failed(Some(failure(&["a"], &[]))));
        run.end(outer, Outcome::Ok);
        run.tell(task, Feedback::Result(String::from("exit code 1")));

        let ended = run.end_one(task, Outcome::Failed(None)).failed.unwrap();
        assert_eq!(ended.failure, failure(&["exit code 1"], &[]));
        assert_eq!(ended.new, 1);
    }

    #[test]
    fn builds_of_a_watch() {
        let mut run = Run::new();
        let group = run.group("serve", Some(1));
        let watch = run.ids.node();

        run.apply(Change::WatchStarted {
            id: watch,
            group,
            name: String::from("serve"),
        });

        let build = |run: &mut Run, watch, outcome| {
            let id = run.ids.node();

            run.apply(Change::BuildStarted {
                id,
                watch,
                name: String::from("build"),
                trigger: None,
            });

            let step = run.step(id, "step");
            run.tell(step, Feedback::Output(b"printed".to_vec()));
            let diagnostic = crate::Diagnostic::error("found");
            let node = Some(step);
            run.apply(Change::Diagnostic { node, diagnostic });
            assert_eq!(run.state.node(step).map(|n| n.build_id), Some(Some(id)));
            run.end(id, outcome);
        };

        for message in ["a", "b", "c"] {
            let outcome = Outcome::Failed(Some(failure(&[message], &[])));
            build(&mut run, watch, outcome);
        }

        build(&mut run, watch, Outcome::Cancelled);
        build(&mut run, watch, skipped());

        // However many there were, nothing is left but the numbers.
        let node = run.state.node(watch).unwrap();
        assert!(node.failures.is_empty() && node.reasons.is_empty());
        assert!(node.cancelled_output.is_empty() && node.cancelled_in.is_none());
        assert!(node.found.is_empty());
        assert!(run.state.group(group).unwrap().found.is_empty());

        let watch = node.watch().unwrap();
        assert!(watch.failed && !watch.is_up());
        assert_eq!((watch.builds.failed, watch.builds.ended()), (3, 5));
    }

    #[test]
    fn only_a_watch_has_builds() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let before = run.state.nodes.clone();

        run.apply(Change::BuildStarted {
            id: run.ids.node(),
            watch: task,
            name: String::from("build"),
            trigger: None,
        });

        run.apply(Change::Up {
            id: task,
            address: None,
        });

        assert_eq!(run.state.nodes, before);
    }

    #[test]
    fn where_it_was_cancelled() {
        let mut run = Run::new();
        let group = run.group("group", None);
        let task = run.task(group, "task");
        let first = run.step(task, "first");
        run.end(first, Outcome::Cancelled);
        let second = run.step(task, "second");
        let inner = run.step(second, "inner");
        run.tell(inner, Feedback::Output(b"printed".to_vec()));
        run.tell(inner, Feedback::Hint(String::from("look")));
        run.end(inner, Outcome::Cancelled);

        let ended = run.end(task, Outcome::Cancelled);

        let Some(Ended::Node(task)) = ended.last() else {
            panic!("{ended:?}");
        };

        let expected = ["second", "inner"].map(String::from);
        assert_eq!(task.node.cancelled_in.as_deref(), Some(&expected[..]));
        assert_eq!(task.node.cancelled_output, b"printed");
        assert_eq!(task.node.output, b"");
        assert_eq!(task.node.cancelled_hints, ["look"]);
        assert!(task.node.hints.is_empty());
    }

    #[test]
    fn groups_in_steps() {
        let mut run = Run::new();
        let outer = run.group("outer", Some(1));
        let task = run.task(outer, "task");
        let step = run.step(task, "step");
        let start = |run: &mut Run, parent, name: &str, total| {
            let id = run.ids.group();
            run.group_in(Some(parent), id, name.to_owned(), total);
            id
        };

        let one = start(&mut run, step, "one", Some(3));
        let a = run.task(one, "a");
        let b = run.task(one, "b");
        assert_eq!(run.state.groups().count(), 1);
        assert_eq!(run.state.groups_in(step).count(), 1);

        let node = run.state.node(a).unwrap();
        assert_eq!((node.group, node.nested_in), (outer, Some(one)));
        assert_eq!((node.parent, node.task_id), (Some(step), task));
        assert_eq!(node.path, ["step", "a"]);

        run.end(a, skipped());
        run.end(b, Outcome::Failed(None));
        let ended = run.apply(Change::GroupEnded { id: one });
        assert_eq!(told(&ended), [("one", None, 0)]);

        // Ending what it was started in ends a group and what is in it.
        let two = start(&mut run, step, "two", None);
        let c = run.task(two, "c");
        let inner = start(&mut run, c, "inner", None);
        run.task(inner, "d");
        let ended = run.end(step, Outcome::Ok);
        let cancelled = Some(&Outcome::Cancelled);

        let expected = [
            ("d", cancelled, 0),
            ("inner", None, 0),
            ("c", cancelled, 0),
            ("two", None, 0),
            ("step", Some(&Outcome::Ok), 0),
        ];

        assert_eq!(told(&ended), expected);

        let Some(Ended::Node(ended)) = ended.last() else {
            panic!("{ended:?}");
        };

        let expected = Tally {
            started: 3,
            failed: 1,
            skipped: 1,
            cancelled: 1,
            ..Tally::default()
        };

        assert_eq!((ended.node.tasks, ended.node.not_started), (expected, 1));
        assert_eq!(ended.group.tasks.started, 1);

        // There is nothing for it to be a part of anymore.
        let late = start(&mut run, step, "late", None);
        run.task(late, "ignored");
        assert_eq!(run.state.groups.len(), 1);
        assert_eq!(run.active(outer), ["task"]);
    }

    #[test]
    fn groups_left_running_in_a_step() {
        let mut run = Run::new();
        let outer = run.group("outer", None);
        let task = run.task(outer, "task");
        let inner = run.ids.group();
        run.group_in(Some(task), inner, String::from("inner"), None);
        run.task(inner, "a");
        let ended = run.state.end_all(run.now);
        let names = told(&ended).into_iter().map(|(name, ..)| name);
        assert_eq!(names.collect::<Vec<_>>(), ["a", "inner", "task", "outer"]);
        assert!(run.state.groups.is_empty() && run.state.nodes.is_empty());
    }

    #[test]
    fn what_is_not_running_is_ignored() {
        let mut run = Run::new();
        let group = run.group("group", Some(1));
        let over = run.group("over", None);
        run.apply(Change::GroupEnded { id: over });
        let task = run.task(group, "task");
        let ended = run.step(task, "ended");
        run.end(ended, Outcome::Ok);

        let groups = run.state.groups.clone();
        let nodes = run.state.nodes.clone();
        let name = || String::from("ignored");

        let event = LogEvent {
            level: Level::Error,
            target: name(),
            message: name(),
            fields: Vec::new(),
            spans: Vec::new(),
        };

        for id in [ended, run.ids.node()] {
            run.step(id, "ignored");
            run.tell(id, Feedback::Result(name()));
            assert_eq!(run.end(id, Outcome::Ok), []);
        }

        for id in [over, run.ids.group()] {
            run.task(id, "ignored");
            assert_eq!(run.apply(Change::GroupTotal { id, total: 9 }), []);
            assert_eq!(run.apply(Change::GroupEnded { id }), []);
        }

        for change in [
            // These are running already.
            Change::GroupStarted {
                id: group,
                parent: None,
                name: name(),
                total: None,
            },
            Change::TaskStarted {
                id: task,
                group,
                name: name(),
            },
            Change::StepStarted {
                id: task,
                parent: task,
                name: name(),
            },
            Change::Feedback {
                node: None,
                feedback: Feedback::Result(name()),
            },
            Change::Log {
                node: Some(task),
                event,
            },
        ] {
            assert_eq!(run.apply(change), []);
        }

        assert_eq!(run.state.groups, groups);
        assert_eq!(run.state.nodes, nodes);
    }
}
