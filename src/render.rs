//! The look, live and plain.
//!
//! A [`Renderer`] takes in changes and gives the lines which stay. While live,
//! [`Renderer::draw`] gives the lines which are redrawn below them. It writes
//! nothing and is told what the time is.
//!
//! Every line has the same columns, see [`columns`]. Only hints and what
//! programs print are outside of them.
//!
//! A group with a single task is shown as if its steps were its own: the task is
//! only named in the last line, which then stands for both.
//!
//! A command which keeps running is such a task, and its builds are steps of it.
//! What is inside of a build is only told if it fails.
//!
//! The tasks of a group which was started in a task or step are told as steps of
//! that, and its line has the counts of the group.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::iter;
use std::time::Duration;

use unicode_width::UnicodeWidthStr;

use crate::diagnostic::{Diagnostic, Severity};
use crate::line::{
    Line, Role, first_line, format_bytes, format_duration, further_lines, shorten_start,
};
use crate::model::state::{
    Ended, EndedNode, EndedProgram, Failed, Found, Group, Kind, Node, Program, State, Tally, Watch,
    find_told, messages,
};
use crate::model::{
    Change, Failure, Feedback, Field, GroupId, Importance, Invocation, Level, LogEvent, NodeId,
    Outcome, ProgramId, Progress, Route, Unit, Warning,
};
use crate::program::{Exit, command_line};
use crate::settings::Verbosity;
use crate::terminal::{Kept, OutputLines, Size};

/// How wide the column with a time or a word is.
const WORD_WIDTH: usize = 6;
const BAR_WIDTH: usize = 20;
/// How many lines are drawn at most for what is running.
const MAX_RUNNING: usize = 8;
/// How many of the paths a watch watches are named at most.
const MAX_PATHS: usize = 8;
/// How wide the column with the name of a task is padded to at most in plain
/// output, where there is no terminal to take it from.
const PLAIN_NAMES: usize = 24;
/// A step which took less than this is only worth a line if it has something to
/// say.
const WORTH_A_LINE: Duration = Duration::from_millis(100);
/// How long something runs before plain output says so.
const FIRST_REMINDER: Duration = Duration::from_secs(30);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_INTERVAL: u128 = 100;

type Styled<'a> = (Role, &'a str);

const NOTHING: Styled<'_> = (Role::Plain, " ");
const RUNNING: Styled<'_> = (Role::Active, "▸");
const OK: Styled<'_> = (Role::Success, "✓");
const FAILED: Styled<'_> = (Role::Failure, "✗");
const SKIPPED: Styled<'_> = (Role::Skipped, "○");
const CANCELLED: Styled<'_> = (Role::Cancelled, "■");
const WARNING: Styled<'_> = (Role::Warning, "!");
const UP: Styled<'_> = (Role::Active, "●");
const QUESTION: Styled<'_> = (Role::Active, "?");

const ERROR_WORD: Styled<'_> = (Role::Error, "error");
const RUN_WORD: Styled<'_> = (Role::Dim, "run");
const WARNING_WORD: Styled<'_> = (Role::Warning, "warn");
const NOTE_WORD: Styled<'_> = (Role::Dim, "note");
const STOPPING: &str = "stopping, ^C again to stop now";
const NO_TIME: Styled<'_> = (Role::Plain, "");

/// What has to be known about the application and the run.
#[derive(Clone, Debug)]
pub(crate) struct Options {
    /// The name of the application.
    pub(crate) name: String,
    /// The crates of the application. A log event from any other says where it
    /// comes from.
    pub(crate) crates: Vec<String>,
    pub(crate) live: bool,
    pub(crate) verbosity: Verbosity,
}

/// Turns changes into lines.
pub(crate) struct Renderer {
    options: Options,
    state: State,
    /// How wide the longest name of a task is, of those which were started since
    /// something was running.
    names: usize,
    /// How many columns there are to draw in, which is only of use while live.
    columns: usize,
    /// What is only known by tasks, builds and groups which are running.
    tasks: BTreeMap<NodeId, Task>,
    groups: BTreeMap<GroupId, GroupInfo>,
    /// Steps and tasks whose output is shown as it arrives.
    streams: BTreeMap<NodeId, OutputLines>,
    /// The same for programs.
    program_streams: BTreeMap<ProgramId, OutputLines>,
    /// After how long those which run for long are mentioned again.
    reminders: BTreeMap<NodeId, Duration>,
    /// What tasks failed with.
    failures: Vec<Failure>,
    /// The errors which tasks and builds ended with after an interrupt.
    cancelled_by: Vec<Failure>,
    /// The last line of a group which went well, until it is known that no
    /// result follows it.
    last: Option<Line>,
    /// Whether there was a result.
    printed: bool,
    /// How many groups were started.
    started: u64,
    stopping: bool,
    /// What plain output last said about each watch which is up.
    up: BTreeMap<NodeId, Said>,
    held: Option<Held>,
    repeated: Option<Repeated>,
}

/// What plain output says about a watch which is up, held back since the next
/// thing said about the same watch can take its place.
struct Held {
    node: NodeId,
    line: Line,
    /// The paths and routes which were not said before, which go below `line`.
    paths: Vec<String>,
    routes: Vec<Route>,
}

impl Held {
    fn lines(self) -> impl Iterator<Item = Line> {
        let details = detail_lines(&self.routes, &self.paths, usize::MAX);
        iter::once(self.line).chain(details)
    }
}

/// What plain output has said about a watch which is up.
#[derive(Default)]
struct Said {
    line: Line,
    /// How many of its paths and routes.
    paths: usize,
    routes: usize,
}

/// The last line which stays, if that is a warning. The same one is then not told
/// each time it is given.
struct Repeated {
    line: Line,
    /// Its own hints, which have to be the same too.
    own_hints: Vec<Line>,
    /// What followed it.
    hints: Vec<Line>,
    count: u64,
    /// The count when it was last told.
    told: u64,
    since: Duration,
    /// How long after `since` it is told again in plain output.
    due: Duration,
}

impl Repeated {
    fn new(line: Line, own_hints: Vec<Line>, now: Duration) -> Self {
        Self {
            line,
            own_hints,
            hints: Vec::new(),
            count: 1,
            told: 1,
            since: now,
            due: FIRST_REMINDER,
        }
    }

    /// The warning with how many times it was given, if that isn't known yet.
    fn counted(&self) -> Option<Line> {
        if self.count <= self.told {
            return None;
        }

        let mut line = self.line.clone();
        separate(&mut line);
        line.push(Role::Dim, format!("{} times", self.count));
        Some(line)
    }
}

#[derive(Default)]
struct Task {
    /// The hints which were shown.
    hints: Vec<String>,
}

#[derive(Default)]
struct GroupInfo {
    /// The only task once it is over, which is shown with the end of the group.
    only: Option<Box<EndedNode>>,
    /// The tasks which failed, and why.
    failed: Vec<(String, Failure)>,
}

impl Renderer {
    pub(crate) fn new(options: Options) -> Self {
        Self {
            options,
            state: State::default(),
            names: 0,
            columns: usize::from(Size::DEFAULT.columns),
            tasks: BTreeMap::new(),
            groups: BTreeMap::new(),
            streams: BTreeMap::new(),
            program_streams: BTreeMap::new(),
            reminders: BTreeMap::new(),
            failures: Vec::new(),
            cancelled_by: Vec::new(),
            last: None,
            printed: false,
            started: 0,
            stopping: false,
            up: BTreeMap::new(),
            held: None,
            repeated: None,
        }
    }

    /// Take in how much room there is to draw in, which the lines of what comes
    /// next are laid out for.
    pub(crate) fn resize(&mut self, size: Size) {
        self.columns = usize::from(size.columns);
    }

    /// How wide the column with the name of a task is. A longer name is written
    /// in full where it stays, and cut where it is drawn.
    fn name_width(&self) -> usize {
        let most = if self.options.live {
            self.columns / 3
        } else {
            PLAIN_NAMES
        };

        self.names.min(most)
    }

    /// Take in a change which arrived `now` after the start of the run, giving
    /// the lines which stay because of it. These are to be written in one go.
    ///
    /// A run which went well and has a result ends with that, and its only group
    /// has no last line. That line is therefore only given with the change after
    /// it, or by [`Renderer::finish`]. It is drawn until then.
    ///
    /// A warning which is given many times in a row is only told the first time.
    /// How often it was given comes before the next line, and every now and then
    /// from [`Renderer::remind`]. It is drawn until then.
    ///
    /// What plain output says because of a [`Change::Up`], a [`Change::Watching`]
    /// or a [`Change::Forwarding`] is held back, so that several in a row give one
    /// line, followed by the paths and routes of all of them. It comes before the
    /// next line, or from [`Renderer::remind`] or [`Renderer::release`].
    pub(crate) fn apply(&mut self, change: Change, now: Duration) -> Vec<Kept> {
        let held = self.held.take();
        let out = self.without_repeats(change, now);
        self.after_held(held, out)
    }

    fn without_repeats(&mut self, change: Change, now: Duration) -> Vec<Kept> {
        // What is below a warning, if it is one: its further lines and its hints.
        let own_hints = match &change {
            Change::Feedback {
                feedback: Feedback::Warning(warning),
                ..
            } => {
                let below = further_of(&warning.message, None);
                Some(
                    below
                        .chain(warning.hints.iter().map(|h| hint_line(h)))
                        .collect(),
                )
            }
            Change::Log {
                event: LogEvent {
                    level: Level::Warn, ..
                },
                ..
            } => Some(Vec::new()),
            _ => None,
        };

        let is_hint = matches!(
            &change,
            Change::Feedback {
                feedback: Feedback::Hint(..),
                ..
            }
        );

        let out = self.lines(change, now);

        // The last line, or that of the warning in front of its hints.
        let below = own_hints.as_ref().map_or(0, Vec::len);
        let mut lines = out.iter().rev().skip(below);

        let Some(Kept::Line(line)) = lines.next() else {
            return self.end_row(out);
        };

        if let Some(repeated) = &mut self.repeated
            && lines.next().is_none()
        {
            if own_hints.as_ref() == Some(&repeated.own_hints) && repeated.line == *line {
                repeated.count = repeated.count.saturating_add(1);
                return Vec::new();
            }

            if is_hint {
                if repeated.own_hints.contains(line) || repeated.hints.contains(line) {
                    return Vec::new();
                }

                repeated.hints.push(line.clone());
                return out;
            }
        }

        let next = own_hints.map(|hints| Repeated::new(line.clone(), hints, now));
        let out = self.end_row(out);
        self.repeated = next;
        out
    }

    /// Give what is held back, since something else is about to be written.
    pub(crate) fn release(&mut self) -> Vec<Kept> {
        let lines = self.held.take().into_iter().flat_map(Held::lines);
        lines.map(Kept::from).collect()
    }

    /// Put what was held back in front of `out`, which was made after it. It is
    /// held on if nothing is kept and nothing newer is said about the same watch.
    fn after_held(&mut self, held: Option<Held>, mut out: Vec<Kept>) -> Vec<Kept> {
        match (held, &mut self.held) {
            // The newer line takes the place of the one which was held, and what
            // goes below it is added to.
            (Some(mut held), Some(next)) if held.node == next.node => {
                held.paths.append(&mut next.paths);
                held.routes.append(&mut next.routes);
                next.paths = held.paths;
                next.routes = held.routes;
            }
            (Some(held), None) if out.is_empty() => self.held = Some(held),
            (Some(held), _) => {
                out.splice(..0, held.lines().map(Kept::from));
            }
            (None, _) => {}
        }

        out
    }

    /// Put how often a warning was given in front of what comes after it.
    fn end_row(&mut self, mut out: Vec<Kept>) -> Vec<Kept> {
        if !out.is_empty() {
            let counted = self.repeated.take().and_then(|r| r.counted());
            out.splice(..0, counted.map(Kept::from));
        }

        out
    }

    fn lines(&mut self, change: Change, now: Duration) -> Vec<Kept> {
        if let Change::Printed { .. } = &change {
            self.printed = true;

            if self.ends_with_result() {
                self.last = None;
            }

            return Vec::new();
        }

        let mut out = self.take_last();

        match change {
            Change::Log { node, event } => {
                out.push(self.log(node, &event).into());
                return out;
            }
            Change::Diagnostic { node, diagnostic } => {
                let inside = node.and_then(|id| self.state.node(id));
                let name = inside.and_then(|node| self.task_column(node));
                diagnostic_lines(&diagnostic, name, self.nested_path(inside), &mut out);
                self.state
                    .apply(Change::Diagnostic { node, diagnostic }, now);
                return out;
            }
            Change::Feedback {
                node: None,
                feedback,
            } => {
                self.outside(feedback, &mut out);
                return out;
            }
            Change::Feedback {
                node: Some(id),
                feedback: Feedback::Output(output),
            } if self.is_streamed(id) => {
                let lines = self.streams.entry(id).or_default().push(&output);
                out.extend(lines.into_iter().map(Kept::Output));
                return out;
            }
            Change::Feedback {
                node: Some(id),
                feedback: Feedback::Warning(warning),
            } => {
                if let Some(node) = self.state.node(id) {
                    let name = self.task_column(node);
                    let path = self.nested_path(Some(node));
                    warning_lines(&warning, name, path, &mut out);
                }

                return out;
            }
            Change::Feedback {
                node: Some(id),
                feedback: Feedback::Note(note),
            } => {
                if self.options.verbosity != Verbosity::Quiet
                    && let Some(node) = self.state.node(id)
                {
                    let name = self.task_column(node);
                    let path = self.nested_path(Some(node));
                    note_lines(&note, name, path, &mut out);
                }

                return out;
            }
            Change::ProgramStarted {
                id,
                node,
                invocation,
            } => {
                let started = Change::ProgramStarted {
                    id,
                    node,
                    invocation,
                };

                self.state.apply(started, now);
                self.program_started(id, &mut out);
                return out;
            }
            Change::ProgramOutput { id, output } if self.program_streams.contains_key(&id) => {
                let lines = self.program_streams.entry(id).or_default().push(&output);
                out.extend(lines.into_iter().map(Kept::Output));
                return out;
            }
            // NB: A watch doesn't end because of what is said in it, so there is
            // no line which this could wait for.
            Change::Feedback {
                node: Some(id),
                feedback: feedback @ (Feedback::Hint(..) | Feedback::Output(..)),
            } if self.state.node(id).is_some_and(|n| n.watch().is_some()) => {
                self.outside(feedback, &mut out);
                return out;
            }
            change => {
                if let Change::GroupStarted { parent: None, .. } = &change {
                    self.started = self.started.saturating_add(1);

                    // A watch stays while other groups come and go.
                    if self.state.groups().all(|g| self.watch(g).is_some()) {
                        let names = self.state.groups().map(|g| g.name.width());
                        self.names = names.max().unwrap_or_default();
                    }
                }

                if let Change::TaskStarted { name, group, .. }
                | Change::WatchStarted { name, group, .. } = &change
                    && self.state.group(*group).is_some_and(|g| g.parent.is_none())
                {
                    self.names = self.names.max(name.width());
                }

                let up = match &change {
                    Change::Up { id, .. }
                    | Change::Watching { id, .. }
                    | Change::Forwarding { id, .. } => Some(*id),
                    _ => None,
                };

                let ended = self.state.apply(change, now);
                self.ended(ended, &mut out);
                self.up_lines(up, &mut out);
            }
        }

        out
    }

    /// The person running the application asked for it to stop, which it does
    /// once what is running noticed.
    pub(crate) fn stop(&mut self) {
        self.stopping = true;
    }

    pub(crate) fn is_running(&self, node: NodeId) -> bool {
        self.state.node(node).is_some()
    }

    /// The task `node` is a part of, which a task in a group started in it is
    /// too, if it is running.
    pub(crate) fn task_of(&self, node: NodeId) -> Option<NodeId> {
        Some(self.state.node(node)?.task_id)
    }

    /// Whether `task` is over and its line was given, which that of the only
    /// task of a group is with the end of the group.
    pub(crate) fn is_done(&self, task: NodeId) -> bool {
        let is_only = |info: &GroupInfo| info.only.as_ref().is_some_and(|e| e.node.id == task);
        !self.is_running(task) && !self.groups.values().any(is_only)
    }

    /// The lines which come before results which are written now, since it is
    /// known that a result follows them.
    pub(crate) fn before_results(&mut self) -> Vec<Kept> {
        self.take_last()
    }

    /// Whether a step of `node` failed with `failure` already, or with what
    /// caused it.
    pub(crate) fn is_told(&self, node: NodeId, failure: &Failure) -> bool {
        self.state.is_told(node, failure)
    }

    /// Whether a task was cancelled by `failure`, or by what caused it.
    pub(crate) fn is_cancelled_by(&self, failure: &Failure) -> bool {
        find_told(failure, &self.cancelled_by).is_some()
    }

    /// End everything which is still running, and tell how much was found outside
    /// of it.
    pub(crate) fn finish(&mut self, now: Duration) -> Vec<Kept> {
        let mut out = self.release();
        out.extend(
            self.repeated
                .take()
                .and_then(|r| r.counted())
                .map(Kept::from),
        );
        out.extend(self.take_last());
        let ended = self.state.end_all(now);
        self.ended(ended, &mut out);
        out.extend(self.take_last());
        out.extend(self.found_outside(now).map(Kept::from));
        out
    }

    /// The watch which a group was started for.
    fn watch(&self, group: &Group) -> Option<&Watch> {
        self.state.nodes(group.id).find_map(Node::watch)
    }

    /// Say that something is up and what it waits for, unless that was the last
    /// thing said about it. Paths and routes are said once, below that line, which
    /// is repeated for any which are added later. What is said about `hold` is
    /// held back.
    fn up_lines(&mut self, hold: Option<NodeId>, out: &mut Vec<Kept>) {
        let quiet = self.options.verbosity == Verbosity::Quiet;

        if self.options.live || self.stopping || quiet {
            return;
        }

        for group in self.state.groups() {
            for node in self.state.nodes(group.id) {
                let Some(watch) = node.watch().filter(|w| w.is_up()) else {
                    continue;
                };

                if node.steps.running() > 0 {
                    continue;
                }

                let start = columns(UP, NO_TIME, None);
                let title = self.title(group, Some(&node.task));
                let line = self.watch_line(watch, None, start, title, usize::MAX);

                let said = self.up.entry(node.id).or_default();
                let paths = watch.paths.get(said.paths..).unwrap_or_default();
                let routes = watch.routes.get(said.routes..).unwrap_or_default();

                if said.line == line && paths.is_empty() && routes.is_empty() {
                    continue;
                }

                said.line = line.clone();
                said.paths = watch.paths.len();
                said.routes = watch.routes.len();

                if hold == Some(node.id) {
                    // It takes its place among the lines now, so this ends a row
                    // of warnings.
                    let counted = self.repeated.take().and_then(|r| r.counted());
                    out.extend(counted.map(Kept::from));

                    self.held = Some(Held {
                        node: node.id,
                        line,
                        paths: paths.to_vec(),
                        routes: routes.to_vec(),
                    });
                } else {
                    let details = detail_lines(routes, paths, usize::MAX);
                    out.push(line.into());
                    out.extend(details.into_iter().map(Kept::from));
                }
            }
        }
    }

    /// The last line for what was found while no group was running, which no
    /// other line counts.
    fn found_outside(&mut self, now: Duration) -> Option<Line> {
        let found = self.state.take_found();

        let symbol = if found.errors > 0 {
            FAILED
        } else if found.is_empty() || self.printed || self.options.verbosity == Verbosity::Quiet {
            return None;
        } else {
            OK
        };

        let mut line = columns(symbol, (Role::Dim, &format_duration(now)), None);
        line.push(Role::Active, &self.options.name);
        line.append(counts(&found));
        Some(line)
    }

    fn take_last(&mut self) -> Vec<Kept> {
        self.last.take().into_iter().map(Kept::from).collect()
    }

    /// An error outside of any task, such as the one the run ended with.
    ///
    /// It is told without what a task already failed with, so there are no lines
    /// if that is all of it.
    pub(crate) fn error(&mut self, failure: &Failure) -> Vec<Kept> {
        let held = self.held.take();
        let out = self.error_lines(failure);
        let out = self.end_row(out);
        self.after_held(held, out)
    }

    fn error_lines(&mut self, failure: &Failure) -> Vec<Kept> {
        let mut out = self.take_last();

        let Some((_, new)) = find_told(failure, &self.failures) else {
            error_lines(failure, &mut out);
            return out;
        };

        if new > 0 {
            joined_lines(
                columns(FAILED, ERROR_WORD, None),
                failure,
                new,
                None,
                &mut out,
            );
        }

        out
    }

    /// The start of the line of a question, and how many other tasks go on while
    /// it is asked.
    pub(crate) fn question(&self, node: Option<NodeId>) -> (Line, usize) {
        let node = node.and_then(|id| self.state.node(id));
        let mut line = question_columns(node.and_then(|n| self.task_column(n)));
        line.append(self.nested_path(node));

        let nodes = self.state.groups().flat_map(|g| self.state.nodes(g.id));
        let tasks = nodes.filter(|n| n.parent.is_none());
        let others = tasks.filter(|t| node.is_none_or(|n| n.task_id != t.id));
        (line, others.count())
    }

    /// What can be done about an error which was shown already, other than what
    /// was said when a task failed with it.
    pub(crate) fn hints(&mut self, hints: &[String]) -> Vec<Kept> {
        let held = self.held.take();
        let mut out = self.take_last();
        let is_new = |hint: &&String| !self.failures.iter().any(|f| f.hints.contains(hint));
        out.extend(hints.iter().filter(is_new).map(|h| hint_line(h).into()));
        let out = self.end_row(out);
        self.after_held(held, out)
    }

    /// The lines of what has been running for long, for plain output. This is to
    /// be asked for every now and then, such as once each second.
    pub(crate) fn remind(&mut self, now: Duration) -> Vec<Kept> {
        let mut out = self.release();
        out.extend(self.reminders_due(now));
        out
    }

    fn reminders_due(&mut self, now: Duration) -> Vec<Kept> {
        let mut out = Vec::new();

        if self.options.live {
            return out;
        }

        if let Some(repeated) = &mut self.repeated {
            let elapsed = now.saturating_sub(repeated.since);

            if elapsed >= repeated.due
                && let Some(line) = repeated.counted()
            {
                repeated.told = repeated.count;
                repeated.due = next_reminder(repeated.due, elapsed);
                out.push(line.into());
            }
        }

        if self.options.verbosity == Verbosity::Quiet {
            return out;
        }

        let is_counted = !out.is_empty();
        let mut reminders = Vec::new();

        for group in self.state.groups() {
            for node in self.running(group) {
                let elapsed = now.saturating_sub(node.started);
                let due = self.reminders.get(&node.id).copied();
                let due = due.unwrap_or(FIRST_REMINDER);

                // It is no news that something which is up still is.
                if elapsed < due || node.watch().is_some_and(Watch::is_up) {
                    continue;
                }

                reminders.push((node.id, next_reminder(due, elapsed)));

                let line = if node.path.is_empty() && is_single(group) {
                    let mut line = columns(RUNNING, (Role::Dim, &format_duration(elapsed)), None);
                    line.append(self.title(group, Some(&node.task)));
                    line.append(self.doing(node, false));
                    line
                } else {
                    self.running_line(node, group, self.task_column(node), now, None)
                };

                out.push(line.into());
            }
        }

        let is_reminded = !reminders.is_empty();
        self.reminders.extend(reminders);

        if !out.is_empty() {
            out.splice(..0, self.take_last());
        }

        // The warning is not the last line anymore.
        if is_reminded && is_counted {
            self.repeated = None;
        } else if is_reminded {
            out = self.end_row(out);
        }

        out
    }

    /// The lines which are redrawn, in the room there is for them.
    pub(crate) fn draw(&self, size: Size, now: Duration) -> Vec<Line> {
        if !self.options.live {
            return Vec::new();
        }

        let columns = usize::from(size.columns);
        let rows = usize::from(size.rows);

        let mut running = Vec::new();
        let mut last = Vec::new();

        for group in self.state.groups() {
            for node in self.running(group) {
                // NB: The last line already says what the task is on.
                if !node.path.is_empty() || !is_single(group) {
                    running.push((group, node));
                }
            }

            let line = self.last_line(group, columns, now);
            last.push((self.watch(group), line));
        }

        // What keeps running stays in its place while others come and go.
        last.sort_by_key(|(watch, _)| watch.is_some());

        // What goes below the line of a watch never takes the place of a line of
        // its own.
        let mut spare = rows.saturating_sub(last.len());
        let mut bottom = Vec::new();

        for (watch, line) in last {
            bottom.push(line);

            if let Some(watch) = watch.filter(|w| w.is_up()) {
                let details = detail_lines(&watch.routes, &watch.paths, columns);
                let before = bottom.len();
                bottom.extend(details.into_iter().take(spare));
                spare = spare.saturating_sub(bottom.len().saturating_sub(before));
            }
        }

        let room = rows.saturating_sub(bottom.len()).min(MAX_RUNNING);

        let shown = if running.len() > room {
            room.saturating_sub(1)
        } else {
            running.len()
        };

        let more = running.len().saturating_sub(shown);
        let names = self.names.min(columns / 3);
        let mut out = Vec::new();

        let counted = self.repeated.as_ref().and_then(Repeated::counted);

        for mut line in counted.into_iter().chain(self.last.clone()) {
            line.truncate(columns);
            out.push(line);
        }

        for (group, node) in running.into_iter().take(shown) {
            let name = shorten_start(&node.task, names);
            let name = self.is_named(group).then_some((name.as_str(), names));
            out.push(self.running_line(node, group, name, now, Some(columns)));
        }

        if more > 0 && room > 0 {
            let mut line = self::columns(NOTHING, NO_TIME, None);
            line.push(Role::Dim, format!("… and {more} more"));
            line.truncate(columns);
            out.push(line);
        }

        out.extend(bottom);
        // NB: The last line is the one to keep.
        out.split_off(out.len().saturating_sub(rows))
    }

    /// What is going on in a group, in the order its tasks were started. A line
    /// then keeps its place until its task is over.
    ///
    /// A step with many tasks in it is there as well, for their counts.
    fn running(&self, group: &Group) -> Vec<&Node> {
        let nodes = self.state.nodes(group.id).collect::<Vec<_>>();
        let inside = |parent| nodes.iter().rev().filter(move |n| n.parent == parent);
        let mut next = inside(None).copied().collect::<Vec<_>>();
        let mut running = Vec::new();

        while let Some(node) = next.pop() {
            if node.steps.running() == 0 || self.counted(node).next().is_some() {
                running.push(node);
            }

            next.extend(inside(Some(node.id)));
        }

        running
    }

    /// The groups in a task or step whose tasks are counted.
    fn counted(&self, node: &Node) -> impl Iterator<Item = &Group> {
        self.state.groups_in(node.id).filter(|g| !is_single(g))
    }

    /// The innermost task which `node` is or is a part of, if that is one of many
    /// in a task or step.
    fn nested_task<'a>(&'a self, node: &'a Node) -> Option<&'a Node> {
        let parent = |node: &&Node| self.state.node(node.parent?);

        iter::successors(Some(node), parent).find(|node| {
            let group = node.nested_in.and_then(|id| self.state.group(id));
            group.is_some_and(|group| !is_single(group))
        })
    }

    /// What was told in a task which is a part of another one, and not just in
    /// that.
    fn nested_path(&self, node: Option<&Node>) -> Line {
        let mut line = Line::default();

        if let Some(task) = node.and_then(|node| self.nested_task(node)) {
            line.push(Role::Dim, format!("{}: ", task.path.join(" › ")));
        }

        line
    }

    fn last_line(&self, group: &Group, width: usize, now: Duration) -> Line {
        let frame = now
            .as_millis()
            .checked_div(SPINNER_INTERVAL)
            .and_then(|n| n.checked_rem(SPINNER.len() as u128))
            .and_then(|n| SPINNER.get(usize::try_from(n).ok()?))
            .unwrap_or(&" ");

        let time = format_duration(now.saturating_sub(group.started));
        let only = self.groups.get(&group.id).and_then(|g| g.only.as_ref());
        let task = self.state.nodes(group.id).find(|n| n.parent.is_none());
        let single = is_single(group);
        let name = task.or(only.map(|e| &e.node)).filter(|_| single);
        let watch = task.and_then(Node::watch).filter(|w| w.is_up());
        let is_busy = task.is_some_and(|t| t.steps.running() > 0);

        let symbol = if watch.is_some() && !is_busy && !self.stopping {
            UP
        } else {
            (Role::Active, *frame)
        };

        let start = columns(symbol, (Role::Dim, &time), None);
        let title = self.title(group, name.map(|n| n.task.as_str()));

        if let Some(watch) = watch {
            // NB: This is empty if nothing in particular is the reason for a build.
            let builds = self.state.nodes(group.id).filter_map(trigger);
            let trigger = is_busy.then(|| builds.last().unwrap_or_default());
            return self.watch_line(watch, trigger, start, title, width);
        }

        let build = |bar: bool| {
            let mut line = start.clone();
            line.append(title.clone());

            if single {
                if let Some(task) = task
                    && (task.steps.running() == 0 || self.counted(task).next().is_some())
                {
                    line.append(self.doing(task, true));
                }
            } else {
                if bar {
                    line.append(progress_bar(group));
                }

                line.push(Role::Plain, " ").push(Role::Dim, count(group));

                if group.tasks.failed > 0 {
                    separate(&mut line);
                    line.push(Role::Failure, format!("{} failed", group.tasks.failed));
                }
            }

            if self.stopping {
                separate(&mut line);
                line.push(Role::Plain, STOPPING);
            }

            line
        };

        let mut line = build(true);

        if line.width() > width {
            line = build(false);
        }

        line.truncate(width);
        line
    }

    /// The last line of a watch which is up.
    ///
    /// If it is too long, what it does is said in fewer words, and then the title
    /// is left out. Addresses go last, since no other line has them, and as a
    /// whole, since a part of one is of no use.
    fn watch_line(
        &self,
        watch: &Watch,
        trigger: Option<&str>,
        start: Line,
        title: Line,
        width: usize,
    ) -> Line {
        let build = |count: usize, titled: bool, state: &Line| {
            let mut parts = Vec::new();

            if titled {
                parts.push(title.clone());
            }

            for address in watch.addresses.iter().take(count) {
                parts.push(styled((Role::Plain, address)));
            }

            parts.push(state.clone());
            parts.retain(|part| part.width() > 0);

            let mut line = start.clone();

            for (n, part) in parts.into_iter().enumerate() {
                if n > 0 {
                    separate(&mut line);
                }

                line.append(part);
            }

            line
        };

        let all = watch.addresses.len();

        let (long, short) = if self.stopping {
            let line = styled((Role::Plain, STOPPING));
            (line.clone(), line)
        } else if let Some(trigger) = trigger {
            let long = styled((Role::Dim, trigger));
            let mut short = long.clone();
            let mut before = build(all, true, &Line::default());
            separate(&mut before);
            short.truncate(width.saturating_sub(before.width()));
            (long, short)
        } else {
            let (long, short) = waits_for(watch);
            (styled(long), styled(short))
        };

        for count in (0..=all).rev() {
            for (titled, state) in [(true, &long), (true, &short), (false, &short)] {
                let line = build(count, titled, state);

                if line.width() <= width && line.width() > start.width() {
                    return line;
                }
            }
        }

        let mut line = build(0, short.width() == 0, &short);
        line.truncate(width);
        line
    }

    fn ended(&mut self, ended: Vec<Ended>, out: &mut Vec<Kept>) {
        for ended in ended {
            match ended {
                Ended::Node(ended) => self.node_ended(ended, out),
                Ended::Program(ended) => self.program_ended(&ended, out),
                // What it is a part of has its counts.
                Ended::Group(ended) if ended.group.parent.is_some() => {}
                Ended::Group(ended) => {
                    let info = self.groups.remove(&ended.group.id).unwrap_or_default();
                    self.group_ended(&ended.group, ended.took, info, out);
                }
            }
        }

        // There turned out to be more tasks than the only one which is over.
        let mut late = Vec::new();

        for (id, info) in &mut self.groups {
            if let Some(group) = self.state.group(*id)
                && !is_single(group)
                && let Some(mut ended) = info.only.take()
            {
                ended.group = group.clone();
                late.push(ended);
            }
        }

        for ended in late {
            self.task_ended(&ended, out);
        }
    }

    /// Say that a program started, if it is shown, and whether what it prints is
    /// shown as it arrives.
    fn program_started(&mut self, id: ProgramId, out: &mut Vec<Kept>) {
        let Some(program) = self.state.program(id) else {
            return;
        };

        if !self.is_shown(&program.invocation) {
            return;
        }

        let mut line = columns(NOTHING, RUN_WORD, self.program_task_column(program));
        line.append(program_text(program, &[]));
        out.push(line.into());

        let node = program.node.and_then(|id| self.state.node(id));

        if self.options.verbosity >= Verbosity::Verbose && self.is_alone(node) {
            self.program_streams.insert(id, OutputLines::default());
        }
    }

    fn program_ended(&mut self, ended: &EndedProgram, out: &mut Vec<Kept>) {
        let program = &ended.program;
        let stream = self.program_streams.remove(&program.id);

        if let Some(line) = stream.and_then(|mut s| s.finish()) {
            out.push(Kept::Output(line));
        }

        if !self.is_shown(&program.invocation) {
            return;
        }

        let time = format_duration(ended.took);
        let time = (Role::Dim, time.as_str());

        let symbol = match ended.exit {
            Some(exit) if exit.is_success() => OK,
            Some(Exit::Unknown) => NOTHING,
            Some(..) => FAILED,
            None => CANCELLED,
        };

        let mut line = columns(symbol, time, self.program_task_column(program));
        line.append(program_text(program, &[]));
        line.append(exit_details(ended.exit));
        out.push(line.into());

        // NB: What was shown as it arrived is not here.
        if self.options.verbosity >= Verbosity::Verbose {
            output_lines(&program.output, out);
        }
    }

    /// Whether a program is told about, rather than only what it printed if
    /// that is shown.
    fn is_shown(&self, invocation: &Invocation) -> bool {
        let least = match invocation.importance {
            Importance::Wanted => Verbosity::Normal,
            Importance::Ordinary => Verbosity::Verbose,
            Importance::Lookup => Verbosity::Debug,
        };

        self.options.verbosity >= least
    }

    fn program_task_column<'a>(&self, program: &'a Program) -> Option<(&'a str, usize)> {
        let group = program.group.and_then(|id| self.state.group(id))?;
        let task = program.task.as_deref()?;
        self.is_named(group).then_some((task, self.name_width()))
    }

    fn node_ended(&mut self, mut ended: Box<EndedNode>, out: &mut Vec<Kept>) {
        ended.outcome = ended.node.settle(&ended.outcome);

        // Being told to stop is how a watch is meant to end.
        if self.stopping && ended.node.watch().is_some() && ended.outcome == Outcome::Cancelled {
            ended.outcome = Outcome::Ok;
        }

        let node = &ended.node;
        self.reminders.remove(&node.id);
        self.up.remove(&node.id);

        if let Some(line) = self.streams.remove(&node.id).and_then(|mut s| s.finish()) {
            out.push(Kept::Output(line));
        }

        let is_step = matches!(node.kind, Kind::Ordinary) && node.parent.is_some();

        if let Some(failure) = node.cancelled_by.clone().filter(|_| !is_step) {
            // A build of it was cancelled by the same.
            if node.watch().is_some() && self.is_cancelled_by(&failure) {
                ended.node.cancelled_by = None;
            }

            self.cancelled_by.push(failure);
        }

        if ended.node.parent.is_some() {
            self.step_ended(&ended, out);
            return;
        }

        if let Some(failed) = &ended.failed {
            let failed = &failed.failure;
            self.failures.push(failed.clone());

            let info = self.groups.entry(ended.group.id).or_default();
            info.failed.push((ended.node.task.clone(), failed.clone()));
        }

        if is_single(&ended.group) {
            let info = self.groups.entry(ended.group.id).or_default();
            info.only = Some(ended);
        } else {
            self.task_ended(&ended, out);
        }
    }

    fn step_ended(&mut self, ended: &EndedNode, out: &mut Vec<Kept>) {
        let hints = self.new_hints(ended);
        let is_build = matches!(ended.node.kind, Kind::Build { .. });

        if is_build {
            // An error which is passed on ends the watch, with the hints of this.
            if let Some(shown) = self.tasks.remove(&ended.node.id) {
                self.tasks.insert(ended.node.task_id, shown);
            }

            if let Some(failed) = &ended.failed {
                // NB: The same one can come back with every build.
                self.failures.retain(|f| *f != failed.failure);
                self.failures.push(failed.failure.clone());
            }
        }

        let verbosity = self.options.verbosity;
        let result = ended.node.result.is_some();
        let has_output = has_output(&ended.node) || has_program_output(&ended.node);

        let has_line = match &ended.outcome {
            outcome if is_build => {
                let found = ended.node.found.errors > 0;
                found || !hints.is_empty() || !self.is_left_out(outcome)
            }
            // What it is a part of says where that was when it stopped.
            Outcome::Cancelled => false,
            _ if !hints.is_empty() => true,
            Outcome::Failed(..) => {
                let new = ended.failed.as_ref().is_some_and(|f| f.new > 0);
                new || result || has_output
            }
            _ if verbosity == Verbosity::Quiet => false,
            _ if verbosity >= Verbosity::Verbose => true,
            _ if self.options.live && self.is_in_one_of_many(ended) => false,
            _ if ended.node.build_id.is_some() => false,
            Outcome::Skipped { .. } => true,
            Outcome::Ok => result || ended.took >= WORTH_A_LINE,
        };

        if !has_line {
            return;
        }

        let name = self.task_column(&ended.node);
        let mut line = outcome_columns(ended, &ended.node.found, name);

        let role = match &ended.outcome {
            Outcome::Failed(..) => Role::Failure,
            _ => Role::Plain,
        };

        line.push(role, ended.node.path.join(" › "));
        line.append(details(ended, &ended.node.found));

        if let Some(trigger) = trigger(&ended.node) {
            separate(&mut line);
            line.push(Role::Dim, trigger);
        }

        out.push(line.into());
        self.below(ended, name, &hints, out);
    }

    /// Show a task which is one of many.
    fn task_ended(&mut self, ended: &EndedNode, out: &mut Vec<Kept>) {
        let hints = self.new_hints(ended);
        self.tasks.remove(&ended.node.id);

        // What it found was already told, and is all there is to say.
        let is_told = ended.outcome == Outcome::Ok
            && !ended.node.found.is_empty()
            && ended.node.result.is_none()
            && self.options.verbosity < Verbosity::Verbose;

        if (is_told || self.is_left_out(&ended.outcome)) && hints.is_empty() {
            return;
        }

        let name = Some((ended.node.task.as_str(), self.name_width()));
        let mut line = outcome_columns(ended, &ended.node.found, name);
        line.push(Role::Strong, &ended.group.name);

        if ended.outcome != Outcome::Cancelled {
            line.push(Role::Plain, " ")
                .push(Role::Dim, count(&ended.group));
        }

        line.append(details(ended, &ended.node.found));
        out.push(line.into());
        self.below(ended, name, &hints, out);
    }

    fn group_ended(&mut self, group: &Group, took: Duration, info: GroupInfo, out: &mut Vec<Kept>) {
        let time = format_duration(took);

        if let Some(ended) = &info.only
            && let Some(watch) = ended.node.watch()
        {
            let watch = watch.clone();
            self.watch_ended(group, ended, &watch, out);
            return;
        }

        let found = &group.found;

        if let Some(mut ended) = info.only {
            let hints = self.new_hints(&ended);
            self.tasks.remove(&ended.node.id);

            if self.is_left_out(&ended.outcome) && hints.is_empty() && found.errors == 0 {
                return;
            }

            // NB: The task can know better how long it took.
            ended.took = ended.took.max(took);
            let mut line = outcome_columns(&ended, found, None);
            line.append(self.title(group, Some(&ended.node.task)));
            line.append(details(&ended, found));

            let went_well =
                found.errors == 0 && matches!(ended.outcome, Outcome::Ok | Outcome::Skipped { .. });
            let verbose = self.options.verbosity >= Verbosity::Verbose;
            let has_output = verbose && has_output(&ended.node);

            if went_well && hints.is_empty() && !has_output {
                self.end_with(line, out);
                return;
            }

            out.push(line.into());
            self.below(&ended, None, &hints, out);
            return;
        }

        for (task, failure) in &info.failed {
            let name = Some((task.as_str(), self.name_width()));
            let mut line = columns(FAILED, ERROR_WORD, name);

            if failure.message.is_empty() {
                line.push(Role::Error, "failed");
                out.push(line.into());
            } else {
                let count = messages(failure).count();
                joined_lines(line, failure, count, name, out);
            }

            out.extend(failure.hints.iter().map(|h| hint_line(h).into()));
        }

        let tasks = &group.tasks;
        let waiting = group.waiting().unwrap_or_default();

        // NB: If everything was started by then it went as it would have anyway.
        let is_stopped = self.stopping && group.waiting() != Some(0);

        let symbol = if tasks.failed > 0 || found.errors > 0 {
            FAILED
        } else if tasks.cancelled > 0 || is_stopped {
            CANCELLED
        } else if self.options.verbosity == Verbosity::Quiet {
            return;
        } else {
            OK
        };

        let mut line = columns(symbol, (Role::Dim, &time), None);
        line.append(self.title(group, None));

        line.append(task_counts(tasks, waiting, found));
        line.append(counts(found));

        if symbol == OK {
            self.end_with(line, out);
        } else {
            out.push(line.into());
        }
    }

    /// The last line of a watch, which counts its builds. Those told how they went,
    /// and the watch is fine no matter how that was.
    fn watch_ended(
        &mut self,
        group: &Group,
        ended: &EndedNode,
        watch: &Watch,
        out: &mut Vec<Kept>,
    ) {
        let hints = self.new_hints(ended);
        self.tasks.remove(&ended.node.id);

        if self.is_left_out(&ended.outcome) && hints.is_empty() {
            return;
        }

        let nothing = Found::default();
        let mut line = outcome_columns(ended, &nothing, None);
        line.append(self.title(group, Some(&ended.node.task)));
        line.append(details(ended, &nothing));

        // Why it failed is what matters then.
        let builds = match ended.outcome {
            Outcome::Failed(..) => Tally::default(),
            _ => watch.builds,
        };

        let total = builds.ended();

        if total > 0 {
            let plural = if total == 1 { "" } else { "s" };
            separate(&mut line);
            line.push(Role::Plain, format!("{total} build{plural}"));
        }

        for (count, role, what) in [
            (builds.skipped, Role::Skipped, "skipped"),
            (builds.failed, Role::Failure, "failed"),
            (builds.cancelled, Role::Cancelled, "cancelled"),
        ] {
            if count > 0 {
                separate(&mut line);
                line.push(role, format!("{count} {what}"));
            }
        }

        out.push(line.into());
        self.below(ended, None, &hints, out);
    }

    /// End a group which went well with `line`, unless there is a result.
    fn end_with(&mut self, line: Line, out: &mut Vec<Kept>) {
        // The run goes on for as long as a watch does, so this isn't its end.
        if self.state.groups().any(|g| self.watch(g).is_some()) {
            out.push(line.into());
        } else if !self.ends_with_result() {
            self.last = Some(line);
        }
    }

    /// Whether a result stands for the last line of the run. With several groups,
    /// such as steps outside of any task, one without its line would look like it
    /// never ended.
    fn ends_with_result(&self) -> bool {
        self.printed && self.started <= 1
    }

    /// What follows the line of something which is over: why, what the program
    /// printed, and what to do about it.
    fn below(
        &self,
        ended: &EndedNode,
        name: Option<(&str, usize)>,
        hints: &[String],
        out: &mut Vec<Kept>,
    ) {
        if let Some(failed) = &ended.failed {
            for message in in_line(failed) {
                further(message, name, out);
            }

            if failed.new > failed.failure.causes.len() {
                let causes = failed.failure.causes.iter().map(String::as_str);
                cause_lines(causes, name, out);
            }
        }

        if let Some(failure) = &ended.node.cancelled_by
            && self.options.verbosity >= Verbosity::Verbose
        {
            cause_lines(messages(failure), name, out);
        }

        if ended.failed.is_some() || self.options.verbosity >= Verbosity::Verbose {
            output_lines(&ended.node.output, out);
            output_lines(&ended.node.cancelled_output, out);
        }

        if ended.failed.is_some() {
            let node = &ended.node;
            let verbose = self.options.verbosity >= Verbosity::Verbose;

            for ended in node.programs.iter().chain(&node.cancelled_programs) {
                let program = &ended.program;

                // NB: It was shown when it ended.
                if program.output.is_empty() || (verbose && self.is_shown(&program.invocation)) {
                    continue;
                }

                let mut line = columns(NOTHING, RUN_WORD, name);
                line.append(program_text(program, &node.path));
                line.append(exit_details(ended.exit));
                out.push(line.into());
                output_lines(&program.output, out);
            }
        }

        out.extend(hints.iter().map(|h| hint_line(h).into()));
    }

    /// The hints which were not shown for the same task or build, which they count
    /// as after this.
    fn new_hints(&mut self, ended: &EndedNode) -> Vec<String> {
        let id = ended.node.build_id.unwrap_or(ended.node.task_id);

        if ended.node.id != id && ended.outcome == Outcome::Cancelled {
            return Vec::new();
        }

        let shown = &mut self.tasks.entry(id).or_default().hints;
        let failure = ended.failed.iter().flat_map(|f| &f.failure.hints);
        let mut new = Vec::new();

        let hints = ended.node.hints.iter().chain(&ended.node.cancelled_hints);

        for hint in failure.chain(hints) {
            if !shown.contains(hint) {
                shown.push(hint.clone());
                new.push(hint.clone());
            }
        }

        new
    }

    /// Whether something was a step of one of many tasks.
    fn is_in_one_of_many(&self, ended: &EndedNode) -> bool {
        let parent = ended.node.parent.and_then(|id| self.state.node(id));
        !is_single(&ended.group) || parent.is_some_and(|n| self.nested_task(n).is_some())
    }

    fn is_left_out(&self, outcome: &Outcome) -> bool {
        self.options.verbosity == Verbosity::Quiet
            && matches!(outcome, Outcome::Ok | Outcome::Skipped { .. })
    }

    /// Whether what a program prints is shown as it arrives, which would be a mess
    /// with several at once.
    fn is_streamed(&self, id: NodeId) -> bool {
        if self.streams.contains_key(&id) {
            return true;
        }

        let node = self.state.node(id);

        self.options.verbosity >= Verbosity::Verbose
            && node.is_some_and(|node| node.output.is_empty())
            && self.is_alone(node)
    }

    /// Whether nothing but `node` is running, or nothing at all outside of a
    /// task.
    fn is_alone(&self, node: Option<&Node>) -> bool {
        let groups = self.state.groups().count();

        match node {
            Some(node) => {
                groups == 1
                    && self.state.group(node.group).is_some_and(is_single)
                    && self.nested_task(node).is_none()
            }
            None => groups == 0,
        }
    }

    /// What is told outside of any task.
    fn outside(&mut self, feedback: Feedback, out: &mut Vec<Kept>) {
        match feedback {
            Feedback::Warning(warning) => warning_lines(&warning, None, Line::default(), out),
            Feedback::Note(note) if self.options.verbosity != Verbosity::Quiet => {
                note_lines(&note, None, Line::default(), out);
            }
            Feedback::Hint(hint) => out.push(hint_line(&hint).into()),
            // NB: It is not known whether what printed this fails.
            Feedback::Output(output) if self.options.verbosity >= Verbosity::Verbose => {
                output_lines(&output, out);
            }
            Feedback::Output(..)
            | Feedback::Note(..)
            | Feedback::Activity(..)
            | Feedback::Progress(..)
            | Feedback::ClearActivity
            | Feedback::ClearProgress
            | Feedback::Result(..)
            | Feedback::Interrupted(..) => {}
        }
    }

    fn log(&self, node: Option<NodeId>, event: &LogEvent) -> Line {
        let (symbol, word) = match event.level {
            Level::Error => (FAILED, ERROR_WORD),
            Level::Warn => (WARNING, WARNING_WORD),
            Level::Info => (NOTHING, (Role::Dim, "info")),
            Level::Debug => (NOTHING, (Role::Dim, "debug")),
            Level::Trace => (NOTHING, (Role::Dim, "trace")),
        };

        let node = node.and_then(|id| self.state.node(id));
        let mut line = columns(symbol, word, node.and_then(|n| self.task_column(n)));
        line.append(self.nested_path(node));
        let in_full = self.options.verbosity >= Verbosity::Debug;

        if !event.target.is_empty() && (in_full || !self.is_own(&event.target)) {
            line.push(Role::Dim, format!("{}: ", event.target));
        }

        if in_full && !event.spans.is_empty() {
            let spans = event.spans.iter().map(|span| {
                if span.fields.is_empty() {
                    span.name.clone()
                } else {
                    format!("{}{{{}}}", span.name, fields(&span.fields))
                }
            });

            let spans = spans.collect::<Vec<_>>().join(" › ");
            line.push(Role::Dim, format!("{spans}: "));
        }

        line.push(Role::Plain, &event.message);

        if !event.fields.is_empty() {
            if !event.message.is_empty() {
                line.push(Role::Plain, "  ");
            }

            line.push(Role::Dim, fields(&event.fields));
        }

        line
    }

    /// Whether a log event comes from the application itself.
    fn is_own(&self, target: &str) -> bool {
        let name = target.split("::").next().unwrap_or(target);
        // The name of a package can have dashes, while targets are paths.
        let mut crates = self.options.crates.iter();
        crates.any(|c| c.replace('-', "_") == name)
    }

    /// The line of something which is running. With a `width`, the outer steps are
    /// left out if it is too long, and then what doesn't fit is cut off.
    fn running_line(
        &self,
        node: &Node,
        group: &Group,
        task: Option<(&str, usize)>,
        now: Duration,
        width: Option<usize>,
    ) -> Line {
        let time = format_duration(now.saturating_sub(node.started));
        let mut steps = node.path.as_slice();

        loop {
            let mut line = columns(RUNNING, (Role::Dim, &time), task);

            if steps.is_empty() {
                line.push(Role::Strong, &group.name);
            } else {
                line.push(Role::Plain, steps.join(" › "));
            }

            line.append(self.doing(node, width.is_some()));

            let Some(width) = width else {
                return line;
            };

            match steps.split_first() {
                Some((_, rest)) if line.width() > width && !rest.is_empty() => steps = rest,
                _ => {
                    line.truncate(width);
                    return line;
                }
            }
        }
    }

    /// How far something has come, and what it is on if that is wanted or all there
    /// is.
    fn doing(&self, node: &Node, activity: bool) -> Line {
        let mut line = Line::default();

        if let Some(progress) = &node.progress {
            line.push(Role::Plain, " ")
                .push(Role::Dim, format_progress(progress));
        }

        let mut is_counted = false;

        for group in self.counted(node) {
            is_counted = true;

            // It says nothing new then, as with a progress.
            if group.name == node.name() {
                line.push(Role::Plain, " ");
            } else {
                separate(&mut line);
                line.push(Role::Plain, &group.name).push(Role::Plain, " ");
            }

            line.push(Role::Dim, count(group));

            if group.tasks.failed > 0 {
                separate(&mut line);
                line.push(Role::Failure, format!("{} failed", group.tasks.failed));
            }
        }

        // A program which is shown is what it is on, unless it said otherwise.
        let program = || {
            let programs = self.state.programs_in(node.id);
            let shown = programs.filter(|p| self.is_shown(&p.invocation)).last();
            shown.map(|p| command_line(&p.invocation))
        };

        if let Some(text) = node.activity.clone().or_else(program)
            && (activity || (node.progress.is_none() && !is_counted))
        {
            separate(&mut line);
            line.push(Role::Dim, text);
        }

        line
    }

    /// The name of the application, of a group, and of its only task.
    fn title(&self, group: &Group, task: Option<&str>) -> Line {
        let mut line = Line::default();
        // A step outside of any task is a task in a group of the same name.
        let task = task.filter(|task| *task != group.name);

        for (role, name) in [
            (Role::Active, self.options.name.as_str()),
            (Role::Strong, &group.name),
            (Role::Task, task.unwrap_or_default()),
        ] {
            if !name.is_empty() {
                if line.width() > 0 {
                    line.push(Role::Plain, " ");
                }

                line.push(role, name);
            }
        }

        line
    }

    /// Whether lines say which task they are about.
    fn is_named(&self, group: &Group) -> bool {
        !is_single(group) || self.state.groups().any(|other| other.id != group.id)
    }

    fn task_column<'a>(&self, node: &'a Node) -> Option<(&'a str, usize)> {
        let is_named = self
            .state
            .group(node.group)
            .is_some_and(|group| self.is_named(group));

        is_named.then_some((node.task.as_str(), self.name_width()))
    }
}

/// After how long something is mentioned again, which is twice as long each time.
fn next_reminder(mut due: Duration, elapsed: Duration) -> Duration {
    while due <= elapsed
        && let Some(next) = due.checked_mul(2)
    {
        due = next;
    }

    due
}

/// Why a build was started.
fn trigger(node: &Node) -> Option<&str> {
    match &node.kind {
        Kind::Build { trigger } => trigger.as_deref(),
        _ => None,
    }
}

/// What a watch does while nothing is built, and the same in fewer words. Is empty
/// if there is nothing to say about that.
fn waits_for(watch: &Watch) -> (Styled<'static>, Styled<'static>) {
    let is_serving = !watch.addresses.is_empty();

    if watch.failed && watch.builds.ok > 0 && is_serving {
        (
            (Role::Plain, "serving the last good build"),
            (Role::Plain, "old build"),
        )
    } else if watch.is_waiting() {
        ((Role::Dim, "waiting for changes"), (Role::Dim, "waiting"))
    } else {
        ((Role::Dim, ""), (Role::Dim, ""))
    }
}

fn styled((role, text): Styled<'_>) -> Line {
    let mut line = Line::default();
    line.push(role, text);
    line
}

/// What goes below the line of a watch which is up: a line for each route, and one
/// with the paths, none of them wider than `width`.
fn detail_lines(routes: &[Route], paths: &[String], width: usize) -> Vec<Line> {
    let start = columns(NOTHING, NO_TIME, None);

    let mut out = Vec::new();

    for route in routes {
        let build = |named: bool| {
            let mut line = start.clone();

            if named {
                line.push(Role::Dim, "forwarding ");
            }

            line.push(Role::Plain, &route.from)
                .push(Role::Dim, " to ")
                .push(Role::Plain, &route.to);
            line
        };

        let mut line = build(true);

        // The word is left out before any of the route is.
        if line.width() > width {
            line = build(false);
            line.truncate(width);
        }

        out.push(line);
    }

    if !paths.is_empty() {
        out.push(watching_line(start, paths, width));
    }

    out
}

/// As many of the paths as there is room for, and how many more there are.
fn watching_line(start: Line, paths: &[String], width: usize) -> Line {
    let build = |count: usize| {
        let mut line = start.clone();
        line.push(Role::Dim, "watching ");

        for (n, path) in paths.iter().take(count).enumerate() {
            if n > 0 {
                line.push(Role::Dim, ", ");
            }

            line.push(Role::Plain, path);
        }

        let more = paths.len().saturating_sub(count);

        if more > 0 {
            line.push(Role::Dim, format!(" and {more} more"));
        }

        line
    };

    let shown = paths.len().min(MAX_PATHS);
    let fits = (1..=shown).rev().map(build).find(|l| l.width() <= width);

    fits.unwrap_or_else(|| {
        let mut line = build(1);
        line.truncate(width);
        line
    })
}

fn has_output(node: &Node) -> bool {
    !node.output.is_empty() || !node.cancelled_output.is_empty()
}

/// Whether programs which it ran printed something, which is shown if it fails.
fn has_program_output(node: &Node) -> bool {
    let mut programs = node.programs.iter().chain(&node.cancelled_programs);
    programs.any(|p| !p.program.output.is_empty())
}

/// A program, after the steps leading to what runs it which are not in `inside`.
fn program_text(program: &Program, inside: &[String]) -> Line {
    let mut line = Line::default();
    let path = program.path.strip_prefix(inside).unwrap_or(&program.path);

    for step in path {
        line.push(Role::Plain, step).push(Role::Plain, " › ");
    }

    line.push(Role::Plain, command_line(&program.invocation));

    if let Some(host) = &program.invocation.host {
        line.push(Role::Dim, " on ").push(Role::Plain, host);
    }

    line
}

/// How a program ended, unless it went well.
fn exit_details(exit: Option<Exit>) -> Line {
    let mut line = Line::default();

    match exit {
        Some(exit) if exit.is_success() => return line,
        Some(Exit::Unknown) => {
            separate(&mut line);
            line.push(Role::Dim, Exit::Unknown.to_string());
        }
        Some(exit) => {
            separate(&mut line);
            line.push(Role::Failure, exit.to_string());
        }
        None => {
            separate(&mut line);
            line.push(Role::Cancelled, "cancelled");
        }
    }

    line
}

fn is_single(group: &Group) -> bool {
    group.total == Some(1) && group.tasks.started <= 1
}

/// The start of every line: a symbol, a time or a word, and the name of the task
/// with how wide that column is.
pub(crate) fn columns(symbol: Styled<'_>, word: Styled<'_>, task: Option<(&str, usize)>) -> Line {
    let mut line = Line::default();
    let missing = WORD_WIDTH.saturating_sub(word.1.width());

    line.push(symbol.0, symbol.1)
        .push(Role::Plain, " ")
        .push(Role::Plain, " ".repeat(missing))
        .push(word.0, word.1)
        .push(Role::Plain, " ");

    if let Some((name, width)) = task {
        let end = line.width().saturating_add(width);
        line.push(Role::Task, name)
            .pad_to(end)
            .push(Role::Plain, " ");
    }

    line
}

pub(crate) fn question_columns(task: Option<(&str, usize)>) -> Line {
    columns(QUESTION, (Role::Dim, "ask"), task)
}

/// Says that other tasks go on while a question is asked.
pub(crate) fn meanwhile_line(tasks: usize) -> Line {
    let (plural, go) = if tasks == 1 {
        ("", "goes")
    } else {
        ("s", "go")
    };
    above_question(format!("{tasks} task{plural} {go} on in the meantime"))
}

/// Says what is wanted once an answer was refused.
pub(crate) fn refused_line(wanted: &str) -> Line {
    above_question(wanted)
}

fn above_question(text: impl AsRef<str>) -> Line {
    let mut line = columns(NOTHING, NO_TIME, None);
    line.push(Role::Dim, text);
    line
}

/// What can be done about the line above.
pub(crate) fn hint_line(hint: &str) -> Line {
    let mut line = Line::default();
    line.push(Role::Hint, "Hint:")
        .push(Role::Plain, " ")
        .push(Role::Plain, hint);
    line
}

fn warning_lines(warning: &Warning, task: Option<(&str, usize)>, path: Line, out: &mut Vec<Kept>) {
    let mut line = columns(WARNING, WARNING_WORD, task);
    line.append(path);
    line.push(Role::Plain, first_line(&warning.message));
    out.push(line.into());
    further(&warning.message, task, out);
    out.extend(warning.hints.iter().map(|h| hint_line(h).into()));
}

fn note_lines(note: &str, task: Option<(&str, usize)>, path: Line, out: &mut Vec<Kept>) {
    let mut line = columns(NOTHING, NOTE_WORD, task);
    line.append(path);
    line.push(Role::Plain, first_line(note));
    out.push(line.into());
    further(note, task, out);
}

fn diagnostic_lines(
    diagnostic: &Diagnostic,
    task: Option<(&str, usize)>,
    path: Line,
    out: &mut Vec<Kept>,
) {
    let mut line = match diagnostic.severity {
        Severity::Error => columns(FAILED, ERROR_WORD, task),
        Severity::Warning => columns(WARNING, WARNING_WORD, task),
    };

    line.append(path);
    line.push(Role::Plain, first_line(&diagnostic.message));

    if let Some(rule) = &diagnostic.rule {
        line.push(Role::Plain, " ")
            .push(Role::Dim, format!("({rule})"));
    }

    out.push(line.into());
    further(&diagnostic.message, task, out);

    if let Some(location) = diagnostic.location() {
        let mut line = columns(NOTHING, (Role::Dim, "at"), task);
        line.push(Role::Plain, location);
        out.push(line.into());
    }

    for note in &diagnostic.notes {
        note_lines(note, task, Line::default(), out);
    }

    out.extend(diagnostic.hints.iter().map(|h| hint_line(h).into()));
}

/// How the tasks of a group ended.
fn task_counts(tasks: &Tally, not_started: u64, found: &Found) -> Line {
    let mut line = Line::default();

    // NB: A task which found something went well, but saying so next to how much
    // was found would be confusing.
    let ok = if found.is_empty() { tasks.ok } else { 0 };

    for (count, role, what) in [
        (ok, Role::Plain, "ok"),
        (tasks.skipped, Role::Skipped, "skipped"),
        (tasks.failed, Role::Failure, "failed"),
        (tasks.cancelled, Role::Cancelled, "cancelled"),
        (not_started, Role::Plain, "not started"),
    ] {
        if count > 0 {
            separate(&mut line);
            line.push(role, format!("{count} {what}"));
        }
    }

    line
}

/// How much was found, by severity.
fn counts(found: &Found) -> Line {
    let mut line = Line::default();

    for (count, role, what) in [
        (found.errors, Role::Error, "error"),
        (found.warnings, Role::Warning, "warning"),
    ] {
        if count > 0 {
            let plural = if count == 1 { "" } else { "s" };
            separate(&mut line);
            line.push(role, format!("{count} {what}{plural}"));
        }
    }

    line
}

fn error_lines(failure: &Failure, out: &mut Vec<Kept>) {
    let mut line = columns(FAILED, ERROR_WORD, None);
    line.push(Role::Error, first_line(&failure.message));
    out.push(line.into());
    further(&failure.message, None, out);
    cause_lines(failure.causes.iter().map(String::as_str), None, out);
    out.extend(failure.hints.iter().map(|h| hint_line(h).into()));
}

fn cause_lines<'a>(
    causes: impl Iterator<Item = &'a str>,
    task: Option<(&str, usize)>,
    out: &mut Vec<Kept>,
) {
    for cause in causes {
        let mut line = columns(NOTHING, (Role::Dim, "cause"), task);
        line.push(Role::Plain, first_line(cause));
        out.push(line.into());
        further(cause, task, out);
    }
}

/// The lines of a message after its first, below the line it is on.
fn further(message: &str, task: Option<(&str, usize)>, out: &mut Vec<Kept>) {
    out.extend(further_of(message, task).map(Kept::from));
}

fn further_of(message: &str, task: Option<(&str, usize)>) -> impl Iterator<Item = Line> {
    // The task column is left empty, so that the lines read as one.
    let task = task.map(|(_, width)| ("", width));

    further_lines(message).into_iter().map(move |text| {
        let mut line = columns(NOTHING, NO_TIME, task);
        line.push(Role::Plain, text);
        line
    })
}

/// The first `count` messages of a failure on `line`, followed by what else they
/// say.
fn joined_lines(
    mut line: Line,
    failure: &Failure,
    count: usize,
    task: Option<(&str, usize)>,
    out: &mut Vec<Kept>,
) {
    let told = messages(failure).take(count).collect::<Vec<_>>();
    line.push(Role::Error, join(told.iter().map(|m| first_line(m)), ": "));
    out.push(line.into());

    for message in told {
        further(message, task, out);
    }
}

/// The messages of a failure which are on the line of what failed with it.
fn in_line(failed: &Failed) -> impl Iterator<Item = &str> {
    // The causes have lines of their own if all of it is new.
    let is_new = failed.new > failed.failure.causes.len();
    let count = if is_new { 1 } else { failed.new };
    messages(&failed.failure).take(count)
}

fn output_lines(output: &[u8], out: &mut Vec<Kept>) {
    let mut lines = OutputLines::default();
    out.extend(lines.push(output).into_iter().map(Kept::Output));
    out.extend(lines.finish().map(Kept::Output));
}

fn format_progress(progress: &Progress) -> String {
    let format = |n: u64| match progress.unit {
        Unit::Items => n.to_string(),
        Unit::Bytes => format_bytes(n),
    };

    match progress.total {
        Some(total) => format!("{}/{}", format(progress.done), format(total)),
        None => format(progress.done),
    }
}

/// How many tasks are over, out of how many.
fn count(group: &Group) -> String {
    let ended = group.tasks.ended();

    match group.total {
        Some(total) => format!("{ended}/{}", total.max(group.tasks.started)),
        None => ended.to_string(),
    }
}

/// Is empty if it is not known how many tasks there are.
fn progress_bar(group: &Group) -> Line {
    let mut line = Line::default();
    let total = group.total.unwrap_or_default().max(group.tasks.started);

    if group.total.is_none() || total == 0 {
        return line;
    }

    let filled = u128::from(group.tasks.ended())
        .saturating_mul(BAR_WIDTH as u128)
        .checked_div(u128::from(total))
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(BAR_WIDTH)
        .min(BAR_WIDTH);

    line.push(Role::Plain, " ")
        .push(Role::Active, "━".repeat(filled))
        .push(Role::Dim, "─".repeat(BAR_WIDTH.saturating_sub(filled)));

    line
}

fn outcome_columns(ended: &EndedNode, found: &Found, task: Option<(&str, usize)>) -> Line {
    let time = format_duration(ended.took);
    let time = (Role::Dim, time.as_str());

    match &ended.outcome {
        Outcome::Ok | Outcome::Skipped { .. } if found.errors > 0 => columns(FAILED, time, task),
        Outcome::Ok => columns(OK, time, task),
        Outcome::Failed(..) => columns(FAILED, time, task),
        // Nothing ran.
        Outcome::Skipped { .. } => columns(SKIPPED, NO_TIME, task),
        Outcome::Cancelled => columns(CANCELLED, time, task),
    }
}

/// How something ended, what came out of it, and how much was `found`.
fn details(ended: &EndedNode, found: &Found) -> Line {
    let mut line = Line::default();
    let result = ended.node.result.as_deref();

    match &ended.outcome {
        Outcome::Ok => {
            if let Some(result) = result {
                separate(&mut line);
                line.push(Role::Plain, result);
            }
        }
        Outcome::Skipped { reason } => {
            separate(&mut line);
            line.push(Role::Skipped, "skipped");

            if !reason.is_empty() {
                line.push(Role::Skipped, format!(": {reason}"));
            }
        }
        Outcome::Cancelled => {
            separate(&mut line);
            line.push(Role::Cancelled, "cancelled");

            if let Some(path) = &ended.node.cancelled_in {
                let path = path.strip_prefix(&*ended.node.path).unwrap_or(path);
                line.push(Role::Plain, format!(" in {}", path.join(" › ")));
            }
        }
        Outcome::Failed(..) => {
            let message = ended
                .failed
                .as_ref()
                .map(|failed| join(in_line(failed).map(first_line), ": "));

            let message = message.unwrap_or_default();
            let result = result.filter(|result| *result != message);

            let parts = match (message.as_str(), result) {
                ("", None) => [Some("failed"), None],
                ("", result) => [None, result],
                (message, result) => [Some(message), result],
            };

            for part in parts.into_iter().flatten() {
                separate(&mut line);
                line.push(Role::Failure, part);
            }
        }
    }

    let node = &ended.node;

    // One task is as good as a step, and those are not counted either.
    if matches!(ended.outcome, Outcome::Ok | Outcome::Failed(..))
        && node.tasks.started.saturating_add(node.not_started) > 1
    {
        line.append(task_counts(&node.tasks, node.not_started, found));
    }

    line.append(counts(found));
    line
}

pub(crate) fn separate(line: &mut Line) {
    line.push(Role::Dim, " · ");
}

fn fields(fields: &[Field]) -> String {
    let fields = fields.iter().map(|f| format!("{}={}", f.name, f.value));
    fields.collect::<Vec<_>>().join(" ")
}

fn join<'a>(parts: impl Iterator<Item = &'a str>, separator: &str) -> String {
    parts.collect::<Vec<_>>().join(separator)
}
