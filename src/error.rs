//! The error type of fanfare itself.

use std::io;

use tracing_core::dispatcher::SetGlobalDefaultError;
use tracing_log::log_tracer::SetLoggerError;

/// An error raised by fanfare, such as by [`Outcomes::into_result`] when some of
/// the tasks failed.
///
/// The user was already told why they did, so an [`App`] which ends with this
/// doesn't show it again.
///
/// [`App`]: crate::App
/// [`Outcomes::into_result`]: crate::Outcomes::into_result
///
/// # Examples
///
/// ```
/// use std::fs;
///
/// use fanfare::Parallel;
///
/// fn read(paths: &[&str]) -> Result<Vec<String>, fanfare::Error> {
///     Parallel::new("read")
///         .run(paths.iter().map(|path| (path, path)), |_, path| fs::read_to_string(path))
///         .into_result()
/// }
///
/// assert_eq!(read(&["not/there"]).unwrap_err().to_string(), "`not/there` failed");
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

    /// Whether tasks failed, which none does with an error after an interrupt.
    pub(crate) fn is_tasks_failed(&self) -> bool {
        matches!(self.message, Message::TasksFailed { .. })
    }

    pub(crate) fn is_interrupted(&self) -> bool {
        matches!(self.message, Message::Interrupted)
    }

    /// What the user can do about it, other than what its causes say.
    pub(crate) fn hint(&self) -> Option<&str> {
        match &self.message {
            Message::Question { instead, .. } => Some(instead),
            _ => None,
        }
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
    #[message("cannot ask without a terminal")]
    NoTerminal,
    #[message("cannot ask in something which is over")]
    AskedTooLate,
    #[message("there was no answer")]
    NoAnswer,
    #[message("cannot read the answer")]
    ReadingAnswer,
    /// The cause of those above. It has what to do instead of answering.
    #[message("{question}")]
    Question { question: String, instead: String },
}

#[derive(Debug, because::Source)]
enum Source {
    Error(Error),
    SetSubscriber(SetGlobalDefaultError),
    SetLogger(SetLoggerError),
    Io(io::Error),
    #[cfg(not(target_family = "wasm"))]
    CtrlC(ctrlc::Error),
}
