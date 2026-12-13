//! The error type of fanfare itself.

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
pub(crate) enum Message {}

#[derive(Debug, because::Source)]
enum Source {}
