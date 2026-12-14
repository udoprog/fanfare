//! Errors of applications, with their causes and hints.

use std::error::Error;
use std::ops::Deref;

use crate::describe::text;
use crate::model::{Failure, Feedback, Outcome};

/// What an application knows about its errors, which is used to give hints.
///
/// Functions are added with [`Errors::on`] for the types of errors they know
/// something about. Any error can be reported, whether there is a function for
/// it or not.
///
/// # Examples
///
/// Errors built with `because`, where each level of context is an error of the
/// same type:
///
/// ```
/// use std::io;
///
/// use because::Context;
/// use fanfare::Errors;
///
/// #[derive(because::Error)]
/// struct Error {
///     message: Message,
///     source: Option<Box<Source>>,
/// }
///
/// #[derive(because::Message)]
/// enum Message {
///     #[message("Upgrading dependencies")]
///     Upgrading,
///     #[message("Spawning `{program}`")]
///     Spawning { program: String },
/// }
///
/// #[derive(Debug, because::Source)]
/// enum Source {
///     Error(Error),
///     Io(io::Error),
/// }
///
/// let errors = Errors::new().on(|error: &Error, report| {
///     if let Message::Spawning { program } = &error.message {
///         report.hint(format!("make sure `{program}` is installed"));
///     }
/// });
///
/// let spawned = Err::<(), _>(io::Error::other("No such file or directory"));
///
/// let error = spawned
///     .context(Message::Spawning { program: String::from("cargo") })
///     .context(Message::Upgrading)
///     .unwrap_err();
///
/// let report = errors.report(&error);
/// assert_eq!(report.message(), "Upgrading dependencies");
/// assert_eq!(report.causes(), ["Spawning `cargo`", "No such file or directory"]);
/// assert_eq!(report.hints(), ["make sure `cargo` is installed"]);
/// ```
#[derive(Default)]
pub struct Errors {
    functions: Vec<Box<Function>>,
}

type Function = dyn Fn(&(dyn Error + 'static), &mut Report) + Send + Sync;

impl Errors {
    /// Know nothing about any error yet.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Errors;
    ///
    /// let report = Errors::new().report(&std::fmt::Error);
    /// assert!(report.hints().is_empty());
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// Call `f` for errors of the type `E`.
    ///
    /// It is called for the error which is reported and for each of its causes,
    /// as long as they are an `E`. The outermost comes first, and functions for
    /// the same error are called in the order they were added.
    ///
    /// # Examples
    ///
    /// A hint which is only given if there is no better one:
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Errors;
    ///
    /// let errors = Errors::new().on(|error: &io::Error, report| {
    ///     if report.hints().is_empty() && error.kind() == io::ErrorKind::PermissionDenied {
    ///         report.hint("check file or directory permissions");
    ///     }
    /// });
    ///
    /// let report = errors.report(&io::Error::from(io::ErrorKind::PermissionDenied));
    /// assert_eq!(report.hints(), ["check file or directory permissions"]);
    /// ```
    pub fn on<E, F>(mut self, f: F) -> Self
    where
        E: Error + 'static,
        F: Fn(&E, &mut Report) + Send + Sync + 'static,
    {
        self.functions.push(Box::new(move |error, report| {
            if let Some(error) = error.downcast_ref::<E>() {
                f(error, report);
            }
        }));

        self
    }

    /// Take an error apart into its message, causes and hints.
    ///
    /// # Examples
    ///
    /// This takes any error, as well as a boxed one or what `anyhow` has:
    ///
    /// ```
    /// use std::error::Error;
    ///
    /// use anyhow::Context;
    /// use fanfare::Errors;
    ///
    /// let errors = Errors::new();
    ///
    /// let error = "http".parse::<u16>().unwrap_err();
    /// assert_eq!(errors.report(&error).message(), "invalid digit found in string");
    ///
    /// let error = Box::<dyn Error>::from("no port");
    /// assert_eq!(errors.report(&error).message(), "no port");
    ///
    /// let error = "http".parse::<u16>().context("Parsing port").unwrap_err();
    /// let report = errors.report(&error);
    /// assert_eq!(report.message(), "Parsing port");
    /// assert_eq!(report.causes(), ["invalid digit found in string"]);
    /// ```
    pub fn report<M>(&self, error: &impl AnyError<M>) -> Report {
        let mut report = Report::default();
        let mut next = Some(error.as_error());

        while let Some(error) = next {
            report.push(&text(error));

            for f in &self.functions {
                f(error, &mut report);
            }

            next = error.source();
        }

        report
    }
}

/// An error taken apart by [`Errors::report`].
///
/// # Examples
///
/// ```
/// use fanfare::Errors;
///
/// let report = Errors::new().report(&std::io::Error::other("out of paper"));
/// assert_eq!(report.message(), "out of paper");
/// assert!(report.causes().is_empty());
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    failure: Failure,
    shown: bool,
    exit_code: Option<u8>,
}

impl Report {
    /// What went wrong.
    ///
    /// # Examples
    ///
    /// ```
    /// let report = fanfare::Errors::new().report(&std::io::Error::other("out of paper"));
    /// assert_eq!(report.message(), "out of paper");
    /// ```
    pub fn message(&self) -> &str {
        &self.failure.message
    }

    /// Why it went wrong, outermost first.
    ///
    /// A cause is left out if the one before it already says the same, either as
    /// all of its message or at the end of it, as in `Reading config: not found`.
    ///
    /// # Examples
    ///
    /// ```
    /// let error = anyhow::anyhow!("not found")
    ///     .context("Reading config: not found")
    ///     .context("Starting");
    ///
    /// let report = fanfare::Errors::new().report(&error);
    /// assert_eq!(report.causes(), ["Reading config: not found"]);
    /// ```
    pub fn causes(&self) -> &[String] {
        &self.failure.causes
    }

    /// What the user can do about it.
    ///
    /// # Examples
    ///
    /// ```
    /// let errors = fanfare::Errors::new()
    ///     .on(|_: &std::fmt::Error, report| report.hint("try again"));
    ///
    /// assert_eq!(errors.report(&std::fmt::Error).hints(), ["try again"]);
    /// ```
    pub fn hints(&self) -> &[String] {
        &self.failure.hints
    }

    /// Tell the user what they can do about it. The same hint is only given
    /// once.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::ParseIntError;
    ///
    /// let errors = fanfare::Errors::new()
    ///     .on(|_: &ParseIntError, report| report.hint("use a number"));
    ///
    /// let report = errors.report(&"http".parse::<u16>().unwrap_err());
    /// assert_eq!(report.hints(), ["use a number"]);
    /// ```
    pub fn hint(&mut self, hint: impl Into<String>) {
        let hint = hint.into();

        if !self.failure.hints.contains(&hint) {
            self.failure.hints.push(hint);
        }
    }

    /// Say that the user was already shown this failure, such as by the output
    /// of a program. It still counts as a failure, but only its hints are shown.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::fmt;
    ///
    /// #[derive(Debug)]
    /// struct TestsFailed;
    ///
    /// impl fmt::Display for TestsFailed {
    ///     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    ///         f.write_str("tests failed")
    ///     }
    /// }
    ///
    /// impl std::error::Error for TestsFailed {}
    ///
    /// let errors = fanfare::Errors::new()
    ///     .on(|_: &TestsFailed, report| report.already_shown());
    ///
    /// assert!(errors.report(&TestsFailed).is_shown());
    /// ```
    pub fn already_shown(&mut self) {
        self.shown = true;
    }

    /// Whether the user was already shown this failure.
    ///
    /// # Examples
    ///
    /// ```
    /// let report = fanfare::Errors::new().report(&std::fmt::Error);
    /// assert!(!report.is_shown());
    /// ```
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Pick the exit code of an [`App`](crate::App) which ends with this error,
    /// instead of 1.
    ///
    /// The last one which is picked counts, so the innermost cause decides.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::ParseIntError;
    ///
    /// let errors = fanfare::Errors::new()
    ///     .on(|_: &ParseIntError, report| report.exit_with(2));
    ///
    /// let report = errors.report(&"http".parse::<u16>().unwrap_err());
    /// assert_eq!(report.exit_code(), Some(2));
    /// ```
    pub fn exit_with(&mut self, code: u8) {
        self.exit_code = Some(code);
    }

    /// The exit code picked with [`Report::exit_with`].
    ///
    /// # Examples
    ///
    /// ```
    /// let report = fanfare::Errors::new().report(&std::fmt::Error);
    /// assert_eq!(report.exit_code(), None);
    /// ```
    pub fn exit_code(&self) -> Option<u8> {
        self.exit_code
    }

    fn push(&mut self, message: &str) {
        let message = message.trim();
        let Failure {
            message: first,
            causes,
            ..
        } = &mut self.failure;

        if message.is_empty() {
            return;
        }

        if first.is_empty() {
            message.clone_into(first);
            return;
        }

        if !repeats(causes.last().unwrap_or(first), message) {
            causes.push(message.to_owned());
        }
    }

    pub(crate) fn failure(&self) -> &Failure {
        &self.failure
    }

    pub(crate) fn into_failure(self) -> Failure {
        self.failure
    }

    /// How a task or step which failed with this ended, and the feedback to send
    /// right before that. There only is some if the failure was already shown,
    /// since the outcome then has no place for hints.
    pub(crate) fn into_outcome(self) -> (Vec<Feedback>, Outcome) {
        if self.shown {
            let hints = self.failure.hints.into_iter().map(Feedback::Hint);
            return (hints.collect(), Outcome::Failed(None));
        }

        (Vec::new(), Outcome::Failed(Some(self.failure)))
    }
}

/// Whether `message` already says what `cause` does.
fn repeats(message: &str, cause: &str) -> bool {
    message
        .strip_suffix(cause)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with(": "))
}

/// Anything which is an error, or refers to one like `Box<dyn Error>` and
/// `anyhow::Error` do.
///
/// `M` tells the two apart and is always inferred. This can't be implemented
/// outside of fanfare.
///
/// # Examples
///
/// ```
/// use fanfare::{AnyError, Errors};
///
/// fn message<M>(error: impl AnyError<M>) -> String {
///     Errors::new().report(&error).message().to_owned()
/// }
///
/// assert_eq!(message(std::io::Error::other("out of paper")), "out of paper");
/// assert_eq!(message(anyhow::anyhow!("out of paper")), "out of paper");
/// ```
// NB: An `anyhow::Error` is used by reference since the type of the error in it
// is lost once it is converted into a box.
pub trait AnyError<M>: sealed::Sealed<M> {
    #[doc(hidden)]
    fn as_error(&self) -> &(dyn Error + 'static);
}

mod sealed {
    pub trait Sealed<M> {}

    pub enum Itself {}
    pub enum Local {}
    pub enum Shared {}
}

impl<E> sealed::Sealed<sealed::Itself> for E where E: Error + 'static {}

impl<E> AnyError<sealed::Itself> for E
where
    E: Error + 'static,
{
    fn as_error(&self) -> &(dyn Error + 'static) {
        self
    }
}

impl<E> sealed::Sealed<sealed::Local> for E where E: Deref<Target = dyn Error> {}

impl<E> AnyError<sealed::Local> for E
where
    E: Deref<Target = dyn Error>,
{
    fn as_error(&self) -> &(dyn Error + 'static) {
        &**self
    }
}

impl<E> sealed::Sealed<sealed::Shared> for E where E: Deref<Target = dyn Error + Send + Sync> {}

impl<E> AnyError<sealed::Shared> for E
where
    E: Deref<Target = dyn Error + Send + Sync>,
{
    fn as_error(&self) -> &(dyn Error + 'static) {
        &**self
    }
}

#[cfg(test)]
mod tests {
    use std::fmt;
    use std::io;

    use because::Context;

    use super::*;

    #[derive(because::Error)]
    struct TestError {
        message: Message,
        source: Option<Box<Source>>,
    }

    #[derive(because::Message)]
    enum Message {
        #[message("Upgrading")]
        Upgrading,
        #[message("Spawning `{0}`")]
        Spawning(String),
        #[message("exit status: 1")]
        Status,
    }

    #[derive(Debug, because::Source)]
    enum Source {
        Error(TestError),
        Io(io::Error),
        #[source(display)]
        Text(String),
    }

    fn errors() -> Errors {
        Errors::new()
            .on(|error: &TestError, report| match &error.message {
                Message::Upgrading => {}
                Message::Spawning(program) => report.hint(format!("install `{program}`")),
                Message::Status => report.already_shown(),
            })
            .on(|_: &io::Error, report| {
                if report.hints().is_empty() {
                    report.hint("check the disk");
                }
            })
    }

    fn spawning() -> Message {
        Message::Spawning(String::from("cargo"))
    }

    fn io_error() -> io::Error {
        io::Error::other("not found")
    }

    /// An error which displays as the first of these, caused by the rest.
    #[derive(Debug)]
    struct Chain(&'static str, Option<Box<Chain>>);

    impl fmt::Display for Chain {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl Error for Chain {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(self.1.as_deref()?)
        }
    }

    #[track_caller]
    fn check(chain: &[&'static str], message: &str, causes: &[&str]) {
        let error = chain
            .iter()
            .rev()
            .fold(None, |cause, message| {
                Some(Chain(message, cause.map(Box::new)))
            })
            .unwrap();

        let report = Errors::new().report(&error);
        assert_eq!(report.message(), message);
        assert_eq!(report.causes(), causes);
    }

    #[test]
    fn because_chain() {
        let error = Err::<(), _>(io_error())
            .context(spawning())
            .context(Message::Upgrading)
            .unwrap_err();

        let report = errors().report(&error);
        assert_eq!(report.message(), "Upgrading");
        assert_eq!(report.causes(), ["Spawning `cargo`", "not found"]);
        assert_eq!(report.hints(), ["install `cargo`"]);
        assert!(!report.is_shown());
    }

    #[test]
    fn because_without_source() {
        let report = errors().report(&TestError::from(spawning()));
        assert_eq!(report.message(), "Spawning `cargo`");
        assert!(report.causes().is_empty());
    }

    #[test]
    fn because_source_which_is_not_an_error() {
        let error = Err::<(), _>(String::from("no luck"))
            .context(Message::Upgrading)
            .unwrap_err();

        assert_eq!(errors().report(&error).causes(), ["no luck"]);
    }

    #[test]
    fn hints_are_given_once() {
        let error = Err::<(), _>(TestError::from(spawning()))
            .context(spawning())
            .unwrap_err();

        assert_eq!(errors().report(&error).hints(), ["install `cargo`"]);
    }

    #[test]
    fn anyhow_keeps_types() {
        let error = anyhow::Error::from(TestError::from(spawning()));
        assert_eq!(errors().report(&error).hints(), ["install `cargo`"]);

        let report = errors().report(&error.context("Starting"));
        assert_eq!(report.message(), "Starting");
        assert_eq!(report.causes(), ["Spawning `cargo`"]);
        assert_eq!(report.hints(), ["install `cargo`"]);
    }

    #[test]
    fn boxed_errors() {
        let local: Box<dyn Error> = Box::new(io_error());
        let shared: Box<dyn Error + Send + Sync> = Box::new(io_error());

        assert_eq!(errors().report(&local).hints(), ["check the disk"]);
        assert_eq!(errors().report(&shared).hints(), ["check the disk"]);
        assert_eq!(
            errors().report(&Box::new(io_error())).message(),
            "not found"
        );
    }

    #[test]
    fn repeated_causes() {
        check(&["a", "a", "b", "b"], "a", &["b"]);
        check(&["a: b: c", "b: c", "c", "d"], "a: b: c", &["d"]);
        check(&["a", "b: c", "c"], "a", &["b: c"]);
        // These only look alike.
        check(&["no entry", "entry"], "no entry", &["entry"]);
        check(&["a", "b", "a"], "a", &["b", "a"]);
    }

    #[test]
    fn failing_to_display_is_not_a_panic() {
        #[derive(Debug)]
        struct Broken;

        impl fmt::Display for Broken {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("half")?;
                Err(fmt::Error)
            }
        }

        impl Error for Broken {}

        assert_eq!(Errors::new().report(&Broken).message(), "half");
    }

    #[test]
    fn empty_messages() {
        check(&["a", "", "b\n"], "a", &["b"]);
        check(&["", "a", "b"], "a", &["b"]);
        check(&[""], "", &[]);
    }

    #[test]
    fn outcome() {
        let error = Err::<(), _>(io_error()).context(spawning()).unwrap_err();

        let failure = Failure {
            message: String::from("Spawning `cargo`"),
            causes: vec![String::from("not found")],
            hints: vec![String::from("install `cargo`")],
        };

        assert_eq!(
            errors().report(&error).into_outcome(),
            (vec![], Outcome::Failed(Some(failure)))
        );
    }

    #[test]
    fn outcome_when_already_shown() {
        let error = Err::<(), _>(TestError::from(Message::Status))
            .context(spawning())
            .unwrap_err();

        let hint = Feedback::Hint(String::from("install `cargo`"));

        assert_eq!(
            errors().report(&error).into_outcome(),
            (vec![hint], Outcome::Failed(None))
        );
    }
}
