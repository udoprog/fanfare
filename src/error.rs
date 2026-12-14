//! The error type of fanfare itself.

use std::io;

use tracing_core::dispatcher::SetGlobalDefaultError;
use tracing_log::log_tracer::SetLoggerError;

/// An error raised by fanfare.
///
/// # Examples
///
/// ```
/// fn run() -> Result<(), fanfare::Error> {
///     Ok(())
/// }
///
/// # run().unwrap();
/// ```
#[derive(because::Error)]
pub struct Error {
    message: Message,
    source: Option<Box<Source>>,
}

impl Error {
    /// Whether this is only about what the user has seen already.
    pub(crate) fn is_told(&self) -> bool {
        matches!(
            self.message,
            Message::TasksFailed { .. } | Message::Interrupted
        )
    }

    pub(crate) fn is_interrupted(&self) -> bool {
        matches!(self.message, Message::Interrupted)
    }
}

#[derive(because::Message)]
pub(crate) enum Message {
    #[message("Installing the tracing subscriber")]
    InstallSubscriber,
    #[message("Installing the logger of the log crate")]
    InstallLogger,
    #[message("Writing to stdout")]
    WritingStdout,
    #[cfg(not(target_family = "wasm"))]
    #[message("Handling Ctrl-C")]
    HandleCtrlC,
    #[message("{tasks} failed")]
    TasksFailed { tasks: String },
    #[message("Interrupted")]
    Interrupted,
}

#[derive(Debug, because::Source)]
enum Source {
    SetSubscriber(SetGlobalDefaultError),
    SetLogger(SetLoggerError),
    Io(io::Error),
    #[cfg(not(target_family = "wasm"))]
    CtrlC(ctrlc::Error),
}
