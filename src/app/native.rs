//! The real terminal and time, and what there is once for the whole process.

use std::env;
use std::io::{self, IsTerminal};
use std::panic;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use terminal_size::{Height, Width, terminal_size_of};

use super::presenter::Presenter;
use super::{INTERRUPTED, Outside};
use crate::log::{self, Filter};
use crate::model::{Current, Feedback, Warning};
use crate::parallel::on_ctrl_c;
use crate::prompt;
use crate::settings::Terminals;
use crate::terminal::Size;

/// How often what is running is redrawn, for durations and the spinner.
const LIVE_INTERVAL: Duration = Duration::from_millis(50);
/// How often plain output looks for something which has been running for long.
const PLAIN_INTERVAL: Duration = Duration::from_secs(1);
/// How long a second Ctrl-C waits for the terminal to be put in order. It can
/// take forever if whoever reads what is written doesn't.
const END_TIMEOUT: Duration = Duration::from_millis(500);

pub(super) fn outside() -> Outside {
    let started = Instant::now();

    Outside {
        terminals: Terminals {
            stdout: io::stdout().is_terminal(),
            stderr: io::stderr().is_terminal(),
        },
        env: Box::new(|name| env::var_os(name)),
        clock: Box::new(move || started.elapsed()),
        stderr_size: Box::new(|| terminal_size_of(io::stderr()).map(to_size)),
        stdout_size: Box::new(|| terminal_size_of(io::stdout()).map(to_size)),
        stderr: Box::new(io::stderr()),
        stdout: Box::new(io::stdout()),
        keyboard: prompt::keyboard(),
        host: None,
    }
}

fn to_size((Width(columns), Height(rows)): (Width, Height)) -> Size {
    Size { columns, rows }
}

/// The thread which redraws ends once this is dropped.
pub(super) struct Installed {
    _ticker: Sender<()>,
}

pub(super) fn install(presenter: &Arc<Presenter>, filter: Filter) -> Installed {
    Current::set_default(presenter.clone());

    // NB: It only fails if the application has a subscriber or a logger of its
    // own, which it keeps.
    _ = log::install(filter);

    show_panics(presenter.clone());

    let end = {
        let presenter = presenter.clone();
        move || end_now(presenter)
    };

    if let Err(error) = on_ctrl_c(presenter.interrupt(), end) {
        let warning = presenter.errors().report(&error);
        let causes = warning.causes().join(": ");
        let warning = Warning::new(format!("{}: {causes}", warning.message()));
        Current::new(presenter.clone(), None).feedback(Feedback::Warning(warning));
    }

    Installed {
        _ticker: start_ticker(presenter.clone()),
    }
}

/// Have what is drawn make way for the message of a panic.
fn show_panics(presenter: Arc<Presenter>) {
    // NB: The hook can't be changed while panicking, such as in a destructor.
    if thread::panicking() {
        return;
    }

    let previous = panic::take_hook();

    panic::set_hook(Box::new(move |info| {
        if cfg!(panic = "abort") {
            // Nothing else runs after this.
            presenter.finish(None);
        }

        presenter.aside(|| previous(info));
    }));
}

/// Put the terminal in order for a program which ends right after this.
fn end_now(presenter: Arc<Presenter>) -> i32 {
    let (sender, finished) = mpsc::channel();

    let thread = thread::Builder::new().spawn(move || {
        presenter.finish(None);
        _ = sender.send(());
    });

    if thread.is_ok() {
        _ = finished.recv_timeout(END_TIMEOUT);
    }

    i32::from(INTERRUPTED)
}

fn start_ticker(presenter: Arc<Presenter>) -> Sender<()> {
    let (sender, stopped) = mpsc::channel::<()>();

    let interval = if presenter.is_live() {
        LIVE_INTERVAL
    } else {
        PLAIN_INTERVAL
    };

    // NB: Without it, things are still drawn whenever something happens.
    _ = thread::Builder::new()
        .name(String::from("fanfare"))
        .spawn(move || {
            while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                presenter.tick();
            }
        });

    sender
}
