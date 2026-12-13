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

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use unicode_width::UnicodeWidthStr;

use crate::diagnostic::{Diagnostic, Severity};
use crate::line::{Line, Role, format_bytes, format_duration, shorten_start};
use crate::model::state::{Ended, EndedNode, Found, Group, Node, State, find_told, messages};
use crate::model::{
    Change, Failure, Feedback, Field, GroupId, Level, LogEvent, NodeId, Outcome, Progress, Unit,
};
use crate::settings::Verbosity;
use crate::terminal::{Kept, OutputLines, Size};

/// How wide the column with a time or a word is.
const WORD_WIDTH: usize = 6;
const BAR_WIDTH: usize = 20;
/// How many lines are drawn at most for what is running.
const MAX_RUNNING: usize = 8;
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

const ERROR_WORD: Styled<'_> = (Role::Error, "error");
const WARNING_WORD: Styled<'_> = (Role::Warning, "warn");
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
    /// What is only known by tasks and groups which are running.
    tasks: BTreeMap<NodeId, Task>,
    groups: BTreeMap<GroupId, GroupInfo>,
    /// Steps and tasks whose output is shown as it arrives.
    streams: BTreeMap<NodeId, OutputLines>,
    /// After how long those which run for long are mentioned again.
    reminders: BTreeMap<NodeId, Duration>,
    /// What tasks failed with.
    failures: Vec<Failure>,
    /// The last line of a group which went well, until it is known that no
    /// result follows it.
    last: Option<Line>,
    /// Whether there was a result.
    printed: bool,
    /// How many groups were started.
    started: u64,
    stopping: bool,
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
            tasks: BTreeMap::new(),
            groups: BTreeMap::new(),
            streams: BTreeMap::new(),
            reminders: BTreeMap::new(),
            failures: Vec::new(),
            last: None,
            printed: false,
            started: 0,
            stopping: false,
        }
    }

    /// Take in a change which arrived `now` after the start of the run, giving
    /// the lines which stay because of it. These are to be written in one go.
    ///
    /// A run which went well and has a result ends with that, and its only group
    /// has no last line. That line is therefore only given with the change after
    /// it, or by [`Renderer::finish`]. It is drawn until then.
    pub(crate) fn apply(&mut self, change: Change, now: Duration) -> Vec<Kept> {
        if let Change::Printed(..) = &change {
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
                let name = node.and_then(|id| self.task_column(self.state.node(id)?));
                diagnostic_lines(&diagnostic, name, &mut out);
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
                    out.push(warning_line(name, &warning).into());
                }

                return out;
            }
            change => {
                if let Change::GroupStarted { .. } = &change {
                    self.started = self.started.saturating_add(1);

                    if self.state.groups().next().is_none() {
                        self.names = 0;
                    }
                }

                if let Change::TaskStarted { name, group, .. } = &change
                    && self.state.group(*group).is_some()
                {
                    self.names = self.names.max(name.width());
                }

                let ended = self.state.apply(change, now);
                self.ended(ended, &mut out);
            }
        }

        out
    }

    /// The person running the application asked for it to stop, which it does
    /// once what is running noticed.
    pub(crate) fn stop(&mut self) {
        self.stopping = true;
    }

    /// End everything which is still running, and tell how much was found outside
    /// of it.
    pub(crate) fn finish(&mut self, now: Duration) -> Vec<Kept> {
        let mut out = self.take_last();
        let ended = self.state.end_all(now);
        self.ended(ended, &mut out);
        out.extend(self.take_last());
        out.extend(self.found_outside(now).map(Kept::from));
        out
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
        let mut out = self.take_last();

        let Some((_, new)) = find_told(failure, &self.failures) else {
            error_lines(failure, &mut out);
            return out;
        };

        if new > 0 {
            let mut line = columns(FAILED, ERROR_WORD, None);
            line.push(Role::Error, join(messages(failure).take(new), ": "));
            out.push(line.into());
        }

        out
    }

    /// The lines of what has been running for long, for plain output. This is to
    /// be asked for every now and then, such as once each second.
    pub(crate) fn remind(&mut self, now: Duration) -> Vec<Kept> {
        let mut out = Vec::new();

        if self.options.live || self.options.verbosity == Verbosity::Quiet {
            return out;
        }

        let mut reminders = Vec::new();

        for group in self.state.groups() {
            for node in self.running(group) {
                let elapsed = now.saturating_sub(node.started);
                let due = self.reminders.get(&node.id).copied();
                let mut due = due.unwrap_or(FIRST_REMINDER);

                if elapsed < due {
                    continue;
                }

                while due <= elapsed
                    && let Some(next) = due.checked_mul(2)
                {
                    due = next;
                }

                reminders.push((node.id, due));

                let line = if node.path.is_empty() && is_single(group) {
                    let mut line = columns(RUNNING, (Role::Dim, &format_duration(elapsed)), None);
                    line.append(self.title(group, Some(&node.task)));
                    line.append(doing(node, false));
                    line
                } else {
                    running_line(node, group, self.task_column(node), now, None)
                };

                out.push(line.into());
            }
        }

        self.reminders.extend(reminders);

        if !out.is_empty() {
            out.splice(..0, self.take_last());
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

            last.push(self.last_line(group, columns, now));
        }

        let room = rows.saturating_sub(last.len()).min(MAX_RUNNING);

        let shown = if running.len() > room {
            room.saturating_sub(1)
        } else {
            running.len()
        };

        let more = running.len().saturating_sub(shown);
        let names = self.names.min(columns / 3);
        let mut out = Vec::new();

        if let Some(mut line) = self.last.clone() {
            line.truncate(columns);
            out.push(line);
        }

        for (group, node) in running.into_iter().take(shown) {
            let name = shorten_start(&node.task, names);
            let name = self.is_named(group).then_some((name.as_str(), names));
            out.push(running_line(node, group, name, now, Some(columns)));
        }

        if more > 0 && room > 0 {
            let mut line = self::columns(NOTHING, NO_TIME, None);
            line.push(Role::Dim, format!("… and {more} more"));
            line.truncate(columns);
            out.push(line);
        }

        out.extend(last);
        // NB: The last line is the one to keep.
        out.split_off(out.len().saturating_sub(rows))
    }

    /// What is going on in a group, in the order its tasks were started. A line
    /// then keeps its place until its task is over.
    fn running<'a>(&'a self, group: &Group) -> impl Iterator<Item = &'a Node> + use<'a> {
        let id = group.id;

        self.state
            .nodes(id)
            .filter(|node| node.parent.is_none())
            .flat_map(move |task| self.state.active(id).filter(|n| n.task_id == task.id))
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

        let build = |bar: bool| {
            let mut line = columns((Role::Active, frame), (Role::Dim, &time), None);
            line.append(self.title(group, name.map(|n| n.task.as_str())));

            if single {
                if let Some(task) = task
                    && task.steps.running() == 0
                {
                    line.append(doing(task, true));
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
                line.push(Role::Plain, "stopping, ^C again to stop now");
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

    fn ended(&mut self, ended: Vec<Ended>, out: &mut Vec<Kept>) {
        for ended in ended {
            match ended {
                Ended::Node(ended) => self.node_ended(ended, out),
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

    fn node_ended(&mut self, mut ended: Box<EndedNode>, out: &mut Vec<Kept>) {
        ended.outcome = ended.node.settle(&ended.outcome);
        let node = &ended.node;
        self.reminders.remove(&node.id);

        if let Some(line) = self.streams.remove(&node.id).and_then(|mut s| s.finish()) {
            out.push(Kept::Output(line));
        }

        if node.parent.is_some() {
            self.step_ended(&ended, out);
            return;
        }

        if let Some(failed) = &ended.failed {
            let failed = &failed.failure;
            self.failures.push(failed.clone());

            let info = self.groups.entry(ended.group.id).or_default();
            info.failed.push((node.task.clone(), failed.clone()));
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
        let verbosity = self.options.verbosity;
        let result = ended.node.result.is_some();
        let has_output = has_output(&ended.node);

        let has_line = match &ended.outcome {
            // What it is a part of says where that was when it stopped.
            Outcome::Cancelled => false,
            _ if !hints.is_empty() => true,
            Outcome::Failed(..) => {
                let new = ended.failed.as_ref().is_some_and(|f| f.new > 0);
                new || result || has_output
            }
            _ if verbosity == Verbosity::Quiet => false,
            _ if verbosity >= Verbosity::Verbose => true,
            _ if self.options.live && !is_single(&ended.group) => false,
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

        let name = Some((ended.node.task.as_str(), self.names));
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
                self.end_with(line);
                return;
            }

            out.push(line.into());
            self.below(&ended, None, &hints, out);
            return;
        }

        for (task, failure) in &info.failed {
            let mut line = columns(FAILED, ERROR_WORD, Some((task, self.names)));

            let message = match failure.message.as_str() {
                "" => String::from("failed"),
                _ => join(messages(failure), ": "),
            };

            line.push(Role::Error, message);
            out.push(line.into());
            out.extend(failure.hints.iter().map(|h| hint_line(h).into()));
        }

        let tasks = &group.tasks;

        let symbol = if tasks.failed > 0 || found.errors > 0 {
            FAILED
        } else if tasks.cancelled > 0 || self.stopping {
            CANCELLED
        } else if self.options.verbosity == Verbosity::Quiet {
            return;
        } else {
            OK
        };

        let mut line = columns(symbol, (Role::Dim, &time), None);
        line.append(self.title(group, None));

        // NB: A task which found something went well, but saying so next to how
        // much was found would be confusing.
        let ok = if found.is_empty() { tasks.ok } else { 0 };

        for (count, role, what) in [
            (ok, Role::Plain, "ok"),
            (tasks.skipped, Role::Skipped, "skipped"),
            (tasks.failed, Role::Failure, "failed"),
            (tasks.cancelled, Role::Cancelled, "cancelled"),
            (
                group.waiting().unwrap_or_default(),
                Role::Plain,
                "not started",
            ),
        ] {
            if count > 0 {
                separate(&mut line);
                line.push(role, format!("{count} {what}"));
            }
        }

        line.append(counts(found));

        if symbol == OK {
            self.end_with(line);
        } else {
            out.push(line.into());
        }
    }

    /// End a group which went well with `line`, unless there is a result.
    fn end_with(&mut self, line: Line) {
        if !self.ends_with_result() {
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
        if let Some(failed) = &ended.failed
            && failed.new > failed.failure.causes.len()
        {
            cause_lines(&failed.failure, name, out);
        }

        if ended.failed.is_some() || self.options.verbosity >= Verbosity::Verbose {
            output_lines(&ended.node.output, out);
            output_lines(&ended.node.cancelled_output, out);
        }

        out.extend(hints.iter().map(|h| hint_line(h).into()));
    }

    /// The hints which were not shown for the same task, which they count as
    /// after this.
    fn new_hints(&mut self, ended: &EndedNode) -> Vec<String> {
        if ended.node.parent.is_some() && ended.outcome == Outcome::Cancelled {
            return Vec::new();
        }

        let shown = &mut self.tasks.entry(ended.node.task_id).or_default().hints;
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

        self.options.verbosity >= Verbosity::Verbose
            && self.state.groups().count() == 1
            && self.state.node(id).is_some_and(|node| {
                node.output.is_empty() && self.state.group(node.group).is_some_and(is_single)
            })
    }

    /// What is told outside of any task.
    fn outside(&mut self, feedback: Feedback, out: &mut Vec<Kept>) {
        match feedback {
            Feedback::Warning(warning) => out.push(warning_line(None, &warning).into()),
            Feedback::Hint(hint) => out.push(hint_line(&hint).into()),
            // NB: It is not known whether what printed this fails.
            Feedback::Output(output) if self.options.verbosity >= Verbosity::Verbose => {
                output_lines(&output, out);
            }
            Feedback::Output(..)
            | Feedback::Activity(..)
            | Feedback::Progress(..)
            | Feedback::Result(..) => {}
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

        is_named.then_some((node.task.as_str(), self.names))
    }
}

fn has_output(node: &Node) -> bool {
    !node.output.is_empty() || !node.cancelled_output.is_empty()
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

/// What can be done about the line above.
pub(crate) fn hint_line(hint: &str) -> Line {
    let mut line = Line::default();
    line.push(Role::Hint, "Hint:")
        .push(Role::Plain, " ")
        .push(Role::Plain, hint);
    line
}

fn warning_line(task: Option<(&str, usize)>, warning: &str) -> Line {
    let mut line = columns(WARNING, WARNING_WORD, task);
    line.push(Role::Plain, warning);
    line
}

fn diagnostic_lines(diagnostic: &Diagnostic, task: Option<(&str, usize)>, out: &mut Vec<Kept>) {
    let mut line = match diagnostic.severity {
        Severity::Error => columns(FAILED, ERROR_WORD, task),
        Severity::Warning => columns(WARNING, WARNING_WORD, task),
    };

    line.push(Role::Plain, &diagnostic.message);

    if let Some(rule) = &diagnostic.rule {
        line.push(Role::Plain, " ")
            .push(Role::Dim, format!("({rule})"));
    }

    out.push(line.into());

    let location = diagnostic.location();
    let location = location.iter().map(|location| ("at", location));
    let notes = diagnostic.notes.iter().map(|note| ("note", note));

    for (word, text) in location.chain(notes) {
        let mut line = columns(NOTHING, (Role::Dim, word), task);
        line.push(Role::Plain, text);
        out.push(line.into());
    }

    out.extend(diagnostic.hints.iter().map(|h| hint_line(h).into()));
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
    line.push(Role::Error, &failure.message);
    out.push(line.into());
    cause_lines(failure, None, out);
    out.extend(failure.hints.iter().map(|h| hint_line(h).into()));
}

fn cause_lines(failure: &Failure, task: Option<(&str, usize)>, out: &mut Vec<Kept>) {
    for cause in &failure.causes {
        let mut line = columns(NOTHING, (Role::Dim, "cause"), task);
        line.push(Role::Plain, cause);
        out.push(line.into());
    }
}

fn output_lines(output: &[u8], out: &mut Vec<Kept>) {
    let mut lines = OutputLines::default();
    out.extend(lines.push(output).into_iter().map(Kept::Output));
    out.extend(lines.finish().map(Kept::Output));
}

/// The line of something which is running. With a `width`, the outer steps are
/// left out if it is too long, and then what doesn't fit is cut off.
fn running_line(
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

        line.append(doing(node, width.is_some()));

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
fn doing(node: &Node, activity: bool) -> Line {
    let mut line = Line::default();

    if let Some(progress) = &node.progress {
        line.push(Role::Plain, " ")
            .push(Role::Dim, format_progress(progress));
    }

    if let Some(text) = &node.activity
        && (activity || node.progress.is_none())
    {
        separate(&mut line);
        line.push(Role::Dim, text);
    }

    line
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
                line.push(Role::Plain, format!(" in {}", path.join(" › ")));
            }
        }
        Outcome::Failed(..) => {
            let message = ended.failed.as_ref().map(|failed| {
                // The causes have lines of their own if all of it is new.
                let is_new = failed.new > failed.failure.causes.len();
                let count = if is_new { 1 } else { failed.new };
                join(messages(&failed.failure).take(count), ": ")
            });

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

    line.append(counts(found));
    line
}

fn separate(line: &mut Line) {
    line.push(Role::Dim, " · ");
}

fn fields(fields: &[Field]) -> String {
    let fields = fields.iter().map(|f| format!("{}={}", f.name, f.value));
    fields.collect::<Vec<_>>().join(" ")
}

fn join<'a>(parts: impl Iterator<Item = &'a str>, separator: &str) -> String {
    parts.collect::<Vec<_>>().join(separator)
}
