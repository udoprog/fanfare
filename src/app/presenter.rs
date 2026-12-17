//! Shows what is described: ties what is running, the look, and the terminal
//! together.

use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;

use super::{AppBuilder, Outside, SizeFn};
use crate::error::Error;
use crate::host::Host;
use crate::model::{Change, Failure, Feedback, Ids, NodeId, Outcome, Sink};
use crate::output::Printed;
use crate::parallel::Interrupt;
use crate::prompt::{Asking, Desk, Stage};
use crate::render::{self, Renderer};
use crate::report::{Errors, Report};
use crate::settings::{Settings, Stream, Verbosity};
use crate::terminal::{self, Kept, Size, Stdout, Terminal};

/// How wide results are at most if a terminal doesn't say how wide it is.
const DEFAULT_COLUMNS: usize = 80;

// NB: The state is never locked while calling anything which was passed in or
// while writing. Those can log, which ends up here again on the same thread.
pub(super) struct Presenter {
    terminal: Terminal,
    desk: Desk,
    clock: Box<dyn Fn() -> Duration + Send + Sync>,
    /// `None` if stdout is not a terminal.
    stdout_size: Option<Box<SizeFn>>,
    settings: Settings,
    errors: Errors,
    interrupt: Interrupt,
    host: Option<Arc<dyn Host>>,
    ids: Ids,
    state: Mutex<State>,
}

struct State {
    renderer: Renderer,
    /// Results, with the task they were printed in. They are held back until it
    /// is over, and those outside of any task until everything else is written.
    printed: Vec<(Option<NodeId>, Printed)>,
    finished: bool,
}

impl Presenter {
    pub(super) fn new(app: AppBuilder, settings: Settings, outside: Outside) -> Self {
        let renderer = Renderer::new(render::Options {
            name: app.name,
            crates: app.crates,
            live: settings.live,
            verbosity: settings.verbosity,
        });

        let options = terminal::Options {
            live: settings.live,
            stderr_accent: settings.stderr_colored.then_some(settings.accent),
            stdout_accent: settings.stdout_colored.then_some(settings.accent),
        };

        Self {
            terminal: Terminal::new(options, outside.stderr_size, outside.stderr, outside.stdout),
            desk: Desk::new(outside.keyboard),
            clock: outside.clock,
            stdout_size: outside.terminals.stdout.then_some(outside.stdout_size),
            settings,
            errors: app.errors,
            interrupt: Interrupt::new(),
            host: outside.host,
            ids: Ids::default(),
            state: Mutex::new(State {
                renderer,
                printed: Vec::new(),
                finished: false,
            }),
        }
    }

    pub(super) fn errors(&self) -> &Errors {
        &self.errors
    }

    pub(super) fn interrupt(&self) -> &Interrupt {
        &self.interrupt
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn is_reading_input(&self) -> bool {
        self.desk.is_reading_input()
    }

    /// Show what changes by itself, such as durations. This is to be called all
    /// the time while live, and else about once each second.
    pub(super) fn tick(&self) {
        self.change(|state, now| (state.renderer.remind(now), Vec::new()));
    }

    /// Leave the terminal to `f`, which writes whole lines to it by other means.
    pub(super) fn aside<T>(&self, f: impl FnOnce() -> T) -> T {
        self.terminal.interject(f)
    }

    /// End the run, with the error it ended with. Nothing which is described
    /// after this is shown.
    ///
    /// Returns `false` if results could not be written, which the user is told.
    pub(super) fn finish(&self, report: Option<Report>) -> bool {
        // NB: This comes first, since writing can take forever.
        self.desk.restore();
        let now = (self.clock)();
        let columns = self.columns();
        let room = self.room();

        let printed = {
            let mut state = self.lock();

            if mem::replace(&mut state.finished, true) {
                Vec::new()
            } else {
                self.notice_interrupt(&mut state);
                state.renderer.resize(room);
                let mut kept = state.renderer.finish(now);

                if let Some(report) = report {
                    kept.extend(state.error(report));
                }

                self.terminal.queue(kept, Some(Vec::new()));
                mem::take(&mut state.printed)
            }
        };

        for (_, printed) in printed {
            let printed = printed.layout(columns, self.settings.verbosity);
            self.terminal.print(printed);
        }

        let Err(error) = self.terminal.finish() else {
            return true;
        };

        let report = self.errors.report(&error);
        let kept = self.lock().error(report);
        self.terminal.update(kept, None);
        false
    }

    /// Show what is held back, since something else is about to be written.
    fn release(&self) {
        // Only plain output holds anything back.
        if !self.settings.live {
            self.change(|state, _| (state.renderer.release(), Vec::new()));
        }
    }

    /// The room there is for what is drawn, of which there is none unless live.
    fn room(&self) -> Size {
        if self.settings.live {
            self.terminal.room()
        } else {
            Size {
                columns: 0,
                rows: 0,
            }
        }
    }

    /// How wide results can be if stdout is a terminal, and `None` if it isn't.
    fn columns(&self) -> Option<usize> {
        self.stdout_size.as_ref().map(|size| {
            size()
                .map(|size| usize::from(size.columns))
                .filter(|columns| *columns > 0)
                .unwrap_or(DEFAULT_COLUMNS)
        })
    }

    /// Change the state, and show the lines which stay because of it followed by
    /// the results which are to be written.
    fn change(&self, f: impl FnOnce(&mut State, Duration) -> (Vec<Kept>, Vec<Stdout>)) {
        let now = (self.clock)();

        let room = self.room();

        {
            let mut state = self.lock();

            if state.finished {
                return;
            }

            self.notice_interrupt(&mut state);
            state.renderer.resize(room);
            let (kept, results) = f(&mut state, now);

            if kept.is_empty() && results.is_empty() && !self.terminal.start_draw(now) {
                return;
            }

            // NB: What is over must be gone from what is drawn as soon as its
            // line is there.
            let live = state.renderer.draw(room, now);
            self.terminal.queue(kept, Some(live));

            for result in results {
                self.terminal.queue_print(result);
            }
        }

        self.terminal.flush();
    }

    fn notice_interrupt(&self, state: &mut State) {
        if self.interrupt.is_set() {
            state.renderer.stop();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// The results of the tasks which are over, as they are written for
    /// `columns` and `verbosity`, see [`Printed::layout`].
    fn take_ended(&mut self, columns: Option<usize>, verbosity: Verbosity) -> Vec<Stdout> {
        let is_over = |task: &Option<NodeId>| task.is_some_and(|t| self.renderer.is_done(t));

        if !self.printed.iter().any(|(task, _)| is_over(task)) {
            return Vec::new();
        }

        let (ended, held) = mem::take(&mut self.printed)
            .into_iter()
            .partition::<Vec<_>, _>(|(task, _)| is_over(task));

        self.printed = held;
        let ended = ended.into_iter();
        ended
            .map(|(_, printed)| printed.layout(columns, verbosity))
            .collect()
    }

    /// The lines for an error outside of any task.
    fn error(&mut self, report: Report) -> Vec<Kept> {
        if self.renderer.is_cancelled_by(report.failure()) {
            return Vec::new();
        }

        match report.into_outcome() {
            (_, Outcome::Failed(Some(failure))) => self.renderer.error(&failure),
            (feedback, _) => {
                let hints = feedback.into_iter().filter_map(|feedback| match feedback {
                    Feedback::Hint(hint) => Some(hint),
                    _ => None,
                });

                self.renderer.hints(&hints.collect::<Vec<_>>())
            }
        }
    }
}

impl Sink for Presenter {
    fn send(&self, change: Change) {
        // NB: Asked before locking, since it was passed in. Results are only
        // written once the task they were printed in is over.
        let columns = matches!(change, Change::Ended { .. } | Change::GroupEnded { .. })
            .then(|| self.columns());

        let verbosity = self.settings.verbosity;

        self.change(|state, now| {
            if let Change::Printed { node, printed } = &change {
                let task = node.and_then(|node| state.renderer.task_of(node));
                state.printed.push((task, printed.clone()));
            }

            let mut kept = state.renderer.apply(change, now);
            let results = columns.map(|columns| state.take_ended(columns, verbosity));
            let results = results.unwrap_or_default();

            if !results.is_empty() {
                kept.extend(state.renderer.before_results());
            }

            (kept, results)
        });
    }

    fn ids(&self) -> &Ids {
        &self.ids
    }

    fn errors(&self) -> Option<&Errors> {
        Some(&self.errors)
    }

    fn interrupt(&self) -> Option<&Interrupt> {
        Some(&self.interrupt)
    }

    fn host(&self) -> Option<&Arc<dyn Host>> {
        self.host.as_ref()
    }

    fn is_live(&self) -> bool {
        self.settings.live
    }

    fn is_colored(&self, stream: Stream) -> bool {
        self.settings.is_colored(stream)
    }

    fn is_over(&self) -> bool {
        self.lock().finished
    }

    fn is_running(&self, node: NodeId) -> bool {
        self.lock().renderer.is_running(node)
    }

    fn is_told(&self, node: NodeId, failure: &Failure) -> bool {
        self.lock().renderer.is_told(node, failure)
    }

    fn ask(&self, asking: Asking<'_>, is_dropped: &dyn Fn() -> bool) -> Result<String, Error> {
        let is_over = || self.interrupt.is_set() || is_dropped() || self.lock().finished;
        self.release();

        self.desk.ask(&self.terminal, &asking, &is_over, &|| {
            self.lock().renderer.question(asking.node)
        })
    }

    fn ask_async<'a>(&'a self, asking: Asking<'a>) -> Option<BoxFuture<'a, Result<String, Error>>> {
        let host = self.host.as_deref().filter(|host| host.has_keyboard())?;

        Some(Box::pin(async move {
            let has_ended = || asking.node.is_some_and(|node| !self.is_running(node));
            let is_over = || has_ended() || self.lock().finished;
            let start = || self.lock().renderer.question(asking.node);
            let terminal = &self.terminal;
            self.release();
            self.desk
                .ask_async(terminal, &asking, host, is_over, start)
                .await
        }))
    }

    fn can_ask(&self) -> bool {
        let has_keyboard = self.host.as_deref().is_some_and(|host| host.has_keyboard());
        self.desk.has_terminal() || has_keyboard
    }

    fn waits_for_answers(&self) -> bool {
        self.desk.has_terminal()
    }

    fn stage(&self) -> Option<Stage<'_>> {
        Some(self.desk.stage(&self.terminal))
    }
}
