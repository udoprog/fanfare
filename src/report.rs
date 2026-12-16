//! Errors of applications, with their causes and hints.

use std::error::Error;
use std::ops::Deref;
#[cfg(feature = "anyhow")]
use std::{any::Any, fmt, ptr};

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

type Function = dyn Fn(&Level<'_>, &mut Report) + Send + Sync;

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
    /// # Errors of `anyhow`
    ///
    /// An error which was turned into an `anyhow::Error` is found like any other.
    /// One which was given to its `context` is only found with the `anyhow`
    /// feature. Without it the message is shown, but `f` is not called.
    ///
    /// With the feature, these are still not found:
    ///
    /// * A context below another one of the same type. Only the outermost is.
    /// * A context of an `anyhow::Error` which is the cause of some other type of
    ///   error, or was converted into a `Box<dyn Error>`.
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
    ///
    /// A hint for the context of an `anyhow::Error`:
    ///
    #[cfg_attr(feature = "anyhow", doc = "```")]
    #[cfg_attr(not(feature = "anyhow"), doc = "```ignore")]
    /// use anyhow::anyhow;
    /// use fanfare::Errors;
    ///
    /// #[derive(Debug)]
    /// struct CannotCompile(&'static str);
    ///
    /// impl std::fmt::Display for CannotCompile {
    ///     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    ///         write!(f, "cannot compile `{}`", self.0)
    ///     }
    /// }
    ///
    /// impl std::error::Error for CannotCompile {}
    ///
    /// let errors = Errors::new().on(|CannotCompile(name): &CannotCompile, report| {
    ///     report.hint(format!("run `ship build {name}` to build it on its own"));
    /// });
    ///
    /// let error = anyhow!("`cargo build` exited with 101").context(CannotCompile("api"));
    /// let report = errors.report(&error);
    /// assert_eq!(report.hints(), ["run `ship build api` to build it on its own"]);
    /// ```
    pub fn on<E, F>(mut self, f: F) -> Self
    where
        E: Error + Send + Sync + 'static,
        F: Fn(&E, &mut Report) + Send + Sync + 'static,
    {
        self.functions.push(Box::new(move |level, report| {
            if let Some(error) = level.downcast_ref::<E>() {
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
        let mut next = Some(Level::new(error));

        while let Some(level) = next {
            report.push(&text(level.error));

            let own = level.error.downcast_ref::<crate::error::Error>();

            if let Some(hint) = own.and_then(|error| error.hint()) {
                report.hint(hint);
            }

            for f in &self.functions {
                f(&level, &mut report);
            }

            next = level.source();
        }

        report
    }
}

/// One of the errors in a chain of causes.
struct Level<'a> {
    error: &'a (dyn Error + 'static),
    #[cfg(feature = "anyhow")]
    context: Context<'a>,
}

impl<'a> Level<'a> {
    fn new<M>(error: &'a impl AnyError<M>) -> Self {
        Self {
            error: error.as_error(),
            #[cfg(feature = "anyhow")]
            context: Context {
                root: error.as_anyhow(),
                parent: None,
            },
        }
    }

    fn source(&self) -> Option<Self> {
        Some(Self {
            error: self.error.source()?,
            #[cfg(feature = "anyhow")]
            context: Context {
                root: self.context.root,
                parent: Some(self.error),
            },
        })
    }

    fn downcast_ref<E>(&self) -> Option<&'a E>
    where
        E: Error + Send + Sync + 'static,
    {
        let error = self.error.downcast_ref::<E>();

        #[cfg(feature = "anyhow")]
        let error = error.or_else(|| self.context.downcast_ref(self.error));

        error
    }
}

/// Finds what `anyhow` wraps in types of its own, which can't be downcast to.
///
/// Only the `anyhow::Error` at the root knows where those are, but not which
/// level of the chain they belong to. That is told by their address, since a
/// level contains its context.
#[cfg(feature = "anyhow")]
struct Context<'a> {
    root: Option<&'a anyhow::Error>,
    parent: Option<&'a (dyn Error + 'static)>,
}

#[cfg(feature = "anyhow")]
impl<'a> Context<'a> {
    /// Find an `E` which `level` wraps.
    fn downcast_ref<E>(&self, level: &'a (dyn Error + 'static)) -> Option<&'a E>
    where
        E: Error + Send + Sync + 'static,
    {
        type Boxed = Box<dyn Error + Send + Sync>;

        let Some(found) = self.find::<E>(level) else {
            // What `anyhow::Error::from_boxed` was given.
            return self.find::<Boxed>(level)?.downcast_ref();
        };

        // This can also be the next level, and not the context of this one.
        // A context and source of the same type without a size share an address,
        // and only count as the source.
        let is_source = level
            .source()
            .and_then(|source| source.downcast_ref::<E>())
            .is_some_and(|source| ptr::eq(source, found));

        (!is_source).then_some(found)
    }

    /// Find the outermost `T`, if it is stored in `level`.
    fn find<T>(&self, level: &'a (dyn Error + 'static)) -> Option<&'a T>
    where
        T: fmt::Display + fmt::Debug + Send + Sync + 'static,
    {
        let found = self.root?.downcast_ref::<T>()?;

        // NB: A level can be stored inside of its parent, next to the context of
        // that. If the context has no size, then both can have its address.
        let is_in_parent = self.parent.is_some_and(|parent| contains(parent, found));

        (!is_in_parent && contains(level, found)).then_some(found)
    }
}

/// Whether `value` is stored in `error`. The end is included for values without
/// a size.
#[cfg(feature = "anyhow")]
fn contains<T>(error: &(dyn Error + 'static), value: &T) -> bool {
    let start = ptr::from_ref(error).addr();
    let end = start.saturating_add(size_of_val(error));
    (start..=end).contains(&ptr::from_ref(value).addr())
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

    #[cfg(feature = "anyhow")]
    #[doc(hidden)]
    fn as_anyhow(&self) -> Option<&anyhow::Error> {
        None
    }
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

impl<E> sealed::Sealed<sealed::Shared> for E where
    E: Deref<Target = dyn Error + Send + Sync> + 'static
{
}

impl<E> AnyError<sealed::Shared> for E
where
    E: Deref<Target = dyn Error + Send + Sync> + 'static,
{
    fn as_error(&self) -> &(dyn Error + 'static) {
        &**self
    }

    #[cfg(feature = "anyhow")]
    fn as_anyhow(&self) -> Option<&anyhow::Error> {
        (self as &dyn Any).downcast_ref()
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
    fn lines_are_kept() {
        check(
            &["compiling\n  a.scss\n", "no such file\n  ╷\n1 │ x\n\n"],
            "compiling\n  a.scss",
            &["no such file\n  ╷\n1 │ x"],
        );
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

#[cfg(test)]
#[cfg(feature = "anyhow")]
mod anyhow_tests {
    use std::sync::{Arc, Mutex};
    use std::{fmt, io};

    use anyhow::anyhow;

    use super::*;

    fn io_error() -> io::Error {
        io::Error::other("not found")
    }

    /// A type of error which tells its own value, to see what was found where.
    #[derive(Debug)]
    struct Found(&'static str);

    impl fmt::Display for Found {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "found {}", self.0)
        }
    }

    impl Error for Found {}

    /// Like [`Found`], but without a size.
    #[derive(Debug)]
    struct Empty;

    impl fmt::Display for Empty {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("empty")
        }
    }

    impl Error for Empty {}

    /// Store `error` next to its context, as opposed to that of an `anyhow::Error`
    /// which has an allocation of its own.
    fn over<E, C>(error: E, context: C) -> anyhow::Error
    where
        E: Error + Send + Sync + 'static,
        C: fmt::Display + Send + Sync + 'static,
    {
        anyhow::Context::context(Err::<(), _>(error), context).unwrap_err()
    }

    /// Report `error`, and what the functions were called with along with how
    /// many causes were known by then.
    fn calls<M>(error: &impl AnyError<M>) -> Vec<(String, usize)> {
        let calls = Arc::new(Mutex::new(Vec::new()));

        let push = |calls: &Arc<Mutex<Vec<_>>>| {
            let calls = calls.clone();
            move |name: String, report: &Report| {
                calls.lock().unwrap().push((name, report.causes().len()));
            }
        };

        let (found, empty, io) = (push(&calls), push(&calls), push(&calls));

        Errors::new()
            .on(move |error: &Found, report| found(error.to_string(), report))
            .on(move |error: &Empty, report| empty(error.to_string(), report))
            .on(move |error: &io::Error, report| io(error.to_string(), report))
            .report(error);

        calls.lock().unwrap().clone()
    }

    #[track_caller]
    fn check_calls<M>(error: &impl AnyError<M>, expected: &[(&str, usize)]) {
        let calls = calls(error);
        let calls = calls.iter().map(|(name, at)| (name.as_str(), *at));
        assert_eq!(calls.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn every_level() {
        check_calls(&anyhow!("a").context(Found("b")), &[("found b", 0)]);
        check_calls(&anyhow!("a").context(Empty), &[("empty", 0)]);

        let error = anyhow!("a").context("b").context(Found("c")).context("d");
        check_calls(&error, &[("found c", 1)]);

        let error = anyhow!("a")
            .context(Found("b"))
            .context("c")
            .context(Empty)
            .context(io_error())
            .context("d");
        check_calls(&error, &[("not found", 1), ("empty", 2), ("found b", 4)]);

        // The context and the error are stored next to each other.
        let error = over(io_error(), Found("a"));
        check_calls(&error, &[("found a", 0), ("not found", 1)]);
        let error = over(io_error(), Empty);
        check_calls(&error, &[("empty", 0), ("not found", 1)]);
        let error = over(Empty, Found("a"));
        check_calls(&error, &[("found a", 0), ("empty", 1)]);
        let error = over(Empty, "a");
        check_calls(&error.context("b"), &[("empty", 2)]);

        check_calls(&anyhow::Error::from(Empty), &[("empty", 0)]);
    }

    #[test]
    fn context_of_the_same_type() {
        let error = over(Found("a"), Found("b"));
        check_calls(&error, &[("found b", 0), ("found a", 1)]);

        let error = anyhow::Error::from(Found("a"))
            .context("b")
            .context(Found("c"));
        check_calls(&error, &[("found c", 0), ("found a", 2)]);

        // These have the same address, so they count as one. The second message
        // repeats the first, so it isn't a cause.
        check_calls(&over(Empty, Empty), &[("empty", 0)]);

        // `anyhow` only gives access to the outermost one.
        let error = anyhow!("a").context(Found("b")).context(Found("c"));
        check_calls(&error, &[("found c", 0)]);
    }

    #[test]
    fn from_boxed() {
        let error = anyhow::Error::from_boxed(Box::new(Found("a")));
        check_calls(&error, &[("found a", 0)]);
        check_calls(&error.context("b"), &[("found a", 1)]);
    }

    #[test]
    fn below_another_error() {
        #[derive(Debug)]
        struct Outer(anyhow::Error);

        impl fmt::Display for Outer {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("outer")
            }
        }

        impl Error for Outer {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(self.0.as_ref())
            }
        }

        // The context can't be found, but what it was given to can.
        let error = || Outer(anyhow::Error::from(io_error()).context(Found("a")));
        check_calls(&error(), &[("not found", 2)]);

        let error = anyhow::Error::from(error()).context(Found("b"));
        check_calls(&error, &[("found b", 0), ("not found", 3)]);
    }

    #[test]
    fn context_picks_the_exit_code() {
        let errors = Errors::new()
            .on(|_: &Found, report| report.exit_with(2))
            .on(|_: &Empty, report| report.exit_with(3));

        let error = anyhow!("a").context(Found("b"));
        assert_eq!(errors.report(&error).exit_code(), Some(2));
        // The innermost one decides.
        let error = anyhow!("a").context(Empty).context(Found("b"));
        assert_eq!(errors.report(&error).exit_code(), Some(3));
    }
}
