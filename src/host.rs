//! Lets an application run in something other than a process with a terminal,
//! such as a page in a browser, or a simulation which records what it shows.
//!
//! This is not a part of the API. It is public for the tools of fanfare itself,
//! and any release can change it.

use std::future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;

use crate::describe::Scope;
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

/// Have what `scope` runs in know of the thread which is about to be spawned to
/// run `f`. This does nothing for a process.
pub fn thread<T, F>(scope: &Scope, f: F) -> impl FnOnce() -> T + use<T, F>
where
    F: FnOnce() -> T,
{
    let thread = Thread::spawn(scope.0.as_ref().and_then(Current::host));

    move || {
        // Dropped after everything else.
        let thread = thread;
        thread.enter();
        f()
    }
}

/// A thread which is about to be spawned, until this is dropped.
struct Thread(Option<(Arc<dyn Host>, u64)>);

impl Thread {
    fn spawn(host: Option<&Arc<dyn Host>>) -> Self {
        Self(host.map(|host| (host.clone(), host.spawn())))
    }

    fn enter(&self) {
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
