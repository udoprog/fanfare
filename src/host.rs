//! Lets an application run in something other than a process with a terminal,
//! such as a page in a browser, or a simulation which records what it shows.
//!
//! This is not a part of the API. It is public for the tools of fanfare itself,
//! and any release can change it.

use std::cell::Cell;
use std::future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;

use crate::model::Current;

/// What an [`App`](crate::App) is run in.
///
/// The methods after [`Host::read_line`] are for one where time is simulated and
/// threads are used. It then has to know of each thread, and whether it waits.
pub trait Host: Send + Sync {
    /// The columns and rows of the terminal, or `None` if it isn't one.
    fn size(&self) -> Option<(u16, u16)>;

    /// The time since the start of the run.
    fn now(&self) -> Duration;

    /// Take what is written to both stdout and stderr.
    fn write(&self, text: &[u8]);

    /// A run starts, where `redraw` is to be called every now and then. That is
    /// far more often if it `is_live`.
    fn start(&self, is_live: bool, redraw: Box<dyn Fn() + Send + Sync>);

    /// Whether somebody can answer questions.
    ///
    /// Only futures can ask them. Anything else would have to block, and fails as
    /// it does without a terminal.
    fn has_keyboard(&self) -> bool {
        false
    }

    /// Wait for a line to be typed, and give it without its ending. It is `None`
    /// if there is nothing more to read.
    ///
    /// The host shows what is typed, with the end of the line, unless it
    /// `is_secret`. It is given up on if the future is dropped.
    fn read_line(&self, _is_secret: bool) -> BoxFuture<'_, Option<String>> {
        Box::pin(future::ready(None))
    }

    /// Block this thread for as long as `timeout`.
    fn wait(&self, _timeout: Duration) {}

    /// This thread is about to spawn another one, which gets the returned id.
    fn spawn(&self) -> u64 {
        0
    }

    /// This thread is the one which was spawned as `id`.
    fn enter(&self, _id: u64) {}

    /// The thread spawned as `id` is over, or was never started.
    fn exit(&self, _id: u64) {}

    /// Block until the threads which were spawned by this one are over.
    fn join(&self) {}
}

thread_local! {
    static HOST: Cell<Option<Arc<dyn Host>>> = const { Cell::new(None) };
}

/// Have any [`App`](crate::App) which `f` runs on this thread run in `host`.
pub fn run_in<T>(host: Arc<dyn Host>, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<Arc<dyn Host>>);

    impl Drop for Reset {
        fn drop(&mut self) {
            _ = HOST.try_with(|cell| cell.replace(self.0.take()));
        }
    }

    let previous = HOST.try_with(|cell| cell.replace(Some(host)));
    let _reset = Reset(previous.ok().flatten());
    f()
}

/// What a run which is started on this thread is to run in.
pub(crate) fn for_run() -> Option<Arc<dyn Host>> {
    let host = HOST.try_with(|cell| {
        let host = cell.take();
        cell.set(host.clone());
        host
    });

    host.ok().flatten()
}

/// What the current task or step runs in.
pub(crate) fn current() -> Option<Arc<dyn Host>> {
    Current::get()?.host().cloned()
}

/// A thread which is about to be spawned, until this is dropped.
pub(crate) struct Thread(Option<(Arc<dyn Host>, u64)>);

impl Thread {
    pub(crate) fn spawn() -> Self {
        Self(current().map(|host| {
            let id = host.spawn();
            (host, id)
        }))
    }

    pub(crate) fn enter(&self) {
        if let Some((host, id)) = &self.0 {
            host.enter(*id);
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if let Some((host, id)) = &self.0 {
            host.exit(*id);
        }
    }
}
