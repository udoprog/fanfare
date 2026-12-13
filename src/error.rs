//! The error type of fanfare itself.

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

#[derive(because::Message)]
pub(crate) enum Message {
    #[message("Installing the tracing subscriber")]
    InstallSubscriber,
    #[message("Installing the logger of the log crate")]
    InstallLogger,
}

#[derive(Debug, because::Source)]
enum Source {
    SetSubscriber(SetGlobalDefaultError),
    SetLogger(SetLoggerError),
}
