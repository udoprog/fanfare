//! Questions to the user, and programs which need the terminal for themselves.
//!
//! Both go through a [`Desk`], which serves one at a time, and leave what is
//! drawn aside for as long as they take. What is typed comes from a
//! [`Keyboard`], which is passed in like everything else from the outside.

#[cfg(not(target_family = "wasm"))]
mod keyboard;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::future;
use std::io;
use std::pin::pin;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::thread;
use std::time::Duration;

use because::Context;
use futures_channel::oneshot;
use futures_util::future::{Either, select};

#[cfg(not(target_family = "wasm"))]
pub(crate) use self::keyboard::keyboard;
use crate::app;
use crate::describe::{inherit_async, text};
use crate::error::{Error, Message};
use crate::host::Host;
use crate::line::{Line, Role};
use crate::model::{Current, NodeId};
use crate::parallel::Interrupt;
use crate::render::{meanwhile_line, refused_line, separate};
use crate::terminal::{Suspended, Terminal};

/// How often whoever waits for the user looks whether that is still needed.
const INTERVAL: Duration = Duration::from_millis(50);

/// A question which is answered with yes or no.
///
/// While it is asked, what is running makes way for it and goes on behind it. One
/// question is asked at a time, and others wait for their turn. An answer which
/// is neither yes nor no is refused, and the question is asked again with what is
/// wanted.
///
/// # Without a terminal
///
/// Nobody can answer if stdin or stderr is not a terminal, such as in CI. A
/// question then fails at once, with a hint which says what to do instead. That
/// is asked for along with the question, and usually names a flag.
///
/// # Ctrl-C
///
/// In an [`App`], Ctrl-C ends the question with an error. It is to be passed on,
/// and the run then ends with the exit code 130.
///
/// # Outside of an `App`
///
/// Questions work without an [`App`] too, and look the same. Nothing is drawn
/// then which has to make way, and Ctrl-C ends the program as it does anywhere
/// else.
///
/// # Tests
///
/// A test answers with [`Recorder::answer`]. Anything else it is asked fails as
/// it does without a terminal.
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use fanfare::{Confirm, Error};
///
/// fn clean(yes: bool) -> Result<bool, Error> {
///     fanfare::step("removing old images", || {
///         let question = "delete 14 images older than 90 days?";
///
///         if !yes && !Confirm::new(question, "pass `--yes` to agree to it").ask()? {
///             return Ok(false);
///         }
///
///         fanfare::result("14 images");
///         Ok(true)
///     })
/// }
///
/// let recorder = Recorder::new().answer("delete 14 images older than 90 days?", "y");
/// let (cleaned, _) = recorder.record(|_| clean(false));
/// assert!(cleaned?);
/// # Ok::<_, Error>(())
/// ```
///
/// [`App`]: crate::App
/// [`Recorder::answer`]: crate::testing::Recorder::answer
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Confirm(Question);

impl Confirm {
    /// Ask `question`, where `instead` says what to do where nobody can answer,
    /// such as ``pass `--yes` to agree to it``.
    ///
    /// Enter alone means no.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Confirm;
    ///
    /// let confirm = Confirm::new("delete 14 images?", "pass `--yes` to agree to it");
    /// # drop(confirm);
    /// ```
    pub fn new(question: impl fmt::Display, instead: impl fmt::Display) -> Self {
        Self(Question::new(
            question,
            instead,
            Kind::Confirm { default: false },
        ))
    }

    /// Have Enter alone mean yes, for what does no harm.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Confirm;
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new().answer("open the changelog?", "");
    ///
    /// let (open, _) = recorder.record(|_| {
    ///     Confirm::new("open the changelog?", "pass `--open` or `--no-open`")
    ///         .default_yes()
    ///         .ask()
    /// });
    ///
    /// assert!(open?);
    /// # Ok::<_, fanfare::Error>(())
    /// ```
    pub fn default_yes(mut self) -> Self {
        self.0.kind = Kind::Confirm { default: true };
        self
    }

    /// Ask, and block until there is an answer.
    ///
    /// In a future use [`Confirm::ask_async`], or nothing else which is polled by
    /// the same thread goes on.
    ///
    /// # Errors
    ///
    /// Fails if there is no terminal, after Ctrl-C, and if the input ends.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Confirm, Error};
    ///
    /// fn may_publish() -> Result<bool, Error> {
    ///     Confirm::new("publish 3 crates?", "pass `--yes` to publish them").ask()
    /// }
    /// ```
    pub fn ask(self) -> Result<bool, Error> {
        Ok(self.0.ask()? == YES)
    }

    /// Ask, and let others go on until there is an answer.
    ///
    /// Any async runtime will do. The question is taken back if this is dropped.
    ///
    /// # Errors
    ///
    /// Fails as [`Confirm::ask`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Confirm, Error};
    ///
    /// async fn may_publish() -> Result<bool, Error> {
    ///     Confirm::new("publish 3 crates?", "pass `--yes` to publish them")
    ///         .ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<bool, Error> {
        Ok(self.0.ask_async().await? == YES)
    }
}

/// A question which is answered by typing something, such as a name.
///
/// See [`Confirm`] for what all questions have in common, and [`Secret`] for what
/// nobody should see.
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use fanfare::{Error, Input};
///
/// fn version(next: &str) -> Result<String, Error> {
///     Input::new("which version?", "pass `--version`").default(next).ask()
/// }
///
/// let recorder = Recorder::new()
///     .answer("which version?", "2.0.0")
///     .answer("which version?", "");
///
/// let (versions, _) = recorder.record(|_| [version("1.8.3"), version("1.8.3")]);
/// let [typed, default] = versions;
/// assert_eq!(typed?, "2.0.0");
/// assert_eq!(default?, "1.8.3");
/// # Ok::<_, Error>(())
/// ```
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Input(Question);

impl Input {
    /// Ask `question`, where `instead` says what to do where nobody can answer,
    /// such as ``pass `--version` ``.
    ///
    /// Something has to be typed, so Enter alone asks again.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Input;
    ///
    /// let input = Input::new("which version?", "pass `--version`");
    /// # drop(input);
    /// ```
    pub fn new(question: impl fmt::Display, instead: impl fmt::Display) -> Self {
        Self(Question::new(
            question,
            instead,
            Kind::Input { default: None },
        ))
    }

    /// Set what Enter alone means, which is shown with the question.
    ///
    /// This can be empty, for an answer which can be left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Input;
    ///
    /// let input = Input::new("which version?", "pass `--version`").default("1.8.3");
    /// # drop(input);
    /// ```
    pub fn default(mut self, answer: impl fmt::Display) -> Self {
        self.0.kind = Kind::Input {
            default: Some(text(answer)),
        };
        self
    }

    /// Ask, and block until there is an answer, which has no space around it.
    ///
    /// In a future use [`Input::ask_async`], or nothing else which is polled by
    /// the same thread goes on.
    ///
    /// # Errors
    ///
    /// Fails if there is no terminal, after Ctrl-C, and if the input ends.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Input};
    ///
    /// fn name() -> Result<String, Error> {
    ///     Input::new("what is it called?", "pass `--name`").ask()
    /// }
    /// ```
    pub fn ask(self) -> Result<String, Error> {
        self.0.ask()
    }

    /// Ask, and let others go on until there is an answer.
    ///
    /// Any async runtime will do. The question is taken back if this is dropped.
    ///
    /// # Errors
    ///
    /// Fails as [`Input::ask`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Input};
    ///
    /// async fn name() -> Result<String, Error> {
    ///     Input::new("what is it called?", "pass `--name`").ask_async().await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<String, Error> {
        self.0.ask_async().await
    }
}

/// A question which is answered with something nobody should see, such as a
/// password.
///
/// Nothing is shown while it is typed, and only that it was given is shown after
/// that. It is in no error and in nothing a test records. What happens to it
/// from there on is up to the application.
///
/// See [`Confirm`] for what all questions have in common.
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use fanfare::{Error, Secret};
///
/// fn login(registry: &str) -> Result<usize, Error> {
///     let question = format!("password for {registry}?");
///     let password = Secret::new(question, "set `REGISTRY_PASSWORD`").ask()?;
///     Ok(password.len())
/// }
///
/// let recorder = Recorder::new().answer("password for example.com?", "hunter2");
/// let (length, described) = recorder.record(|_| login("example.com"));
/// assert_eq!(length?, 7);
/// assert!(!described.to_string().contains("hunter2"));
/// # Ok::<_, Error>(())
/// ```
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Secret(Question);

impl Secret {
    /// Ask `question`, where `instead` says what to do where nobody can answer,
    /// such as ``set `REGISTRY_PASSWORD` ``.
    ///
    /// Something has to be typed, so Enter alone asks again.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Secret;
    ///
    /// let secret = Secret::new("password for example.com?", "set `REGISTRY_PASSWORD`");
    /// # drop(secret);
    /// ```
    pub fn new(question: impl fmt::Display, instead: impl fmt::Display) -> Self {
        Self(Question::new(question, instead, Kind::Secret))
    }

    /// Ask, and block until there is an answer, which is exactly what was typed.
    ///
    /// In a future use [`Secret::ask_async`], or nothing else which is polled by
    /// the same thread goes on.
    ///
    /// # Errors
    ///
    /// Fails if there is no terminal, after Ctrl-C, and if the input ends.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Secret};
    ///
    /// fn password() -> Result<String, Error> {
    ///     Secret::new("password for example.com?", "set `REGISTRY_PASSWORD`").ask()
    /// }
    /// ```
    pub fn ask(self) -> Result<String, Error> {
        self.0.ask()
    }

    /// Ask, and let others go on until there is an answer.
    ///
    /// Any async runtime will do. The question is taken back if this is dropped.
    ///
    /// # Errors
    ///
    /// Fails as [`Secret::ask`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Secret};
    ///
    /// async fn password() -> Result<String, Error> {
    ///     Secret::new("password for example.com?", "set `REGISTRY_PASSWORD`")
    ///         .ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<String, Error> {
        self.0.ask_async().await
    }
}

/// Leave the terminal to a program which needs it for itself, such as an editor,
/// `ssh` or `sudo`.
///
/// Returns what `f` does, which is to run the program and wait for it. What is
/// running makes way and goes on behind it, as with a [question](Confirm). It
/// also waits for its turn like one, while a question which is asked by `f` does
/// not.
///
/// This doesn't fail without a terminal, since most programs can do without.
/// Outside of an [`App`](crate::App) there is nothing to make way, so this only
/// calls `f`.
///
/// # Examples
///
/// ```
/// use std::io;
/// use std::path::Path;
/// use std::process::Command;
///
/// fn edit(path: &Path) -> io::Result<()> {
///     let status = fanfare::interactive(|| Command::new("vi").arg(path).status())?;
///
///     if !status.success() {
///         return Err(io::Error::other(format!("`vi` ended with {status}")));
///     }
///
///     Ok(())
/// }
/// ```
pub fn interactive<T>(f: impl FnOnce() -> T) -> T {
    let current = Current::get();

    let Some((current, stage)) = current.as_ref().and_then(|c| Some((c, c.stage()?))) else {
        return f();
    };

    let _held = stage.hold();
    let _entered = current.with_terminal().enter();
    f()
}

/// Leave the terminal to a program while a future waits for it.
///
/// This is [`interactive`] for a future. Any async runtime will do.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// async fn edit(editor: impl Future<Output = io::Result<()>>) -> io::Result<()> {
///     fanfare::interactive_async(editor).await
/// }
/// ```
pub async fn interactive_async<F>(future: F) -> F::Output
where
    F: Future,
{
    let current = Current::get();

    let Some((current, stage)) = current.as_ref().and_then(|c| Some((c, c.stage()?))) else {
        return future.await;
    };

    let _held = stage.hold_async().await;

    let future = {
        let _entered = current.with_terminal().enter();
        inherit_async(future)
    };

    future.await
}

const YES: &str = "yes";
const NO: &str = "no";

const YES_OR_NO: &str = "answer `y` or `n`";
const NOTHING_TYPED: &str = "this needs an answer";

#[derive(Clone, Debug)]
pub(crate) struct Question {
    text: String,
    /// What to do where nobody can answer.
    instead: String,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Confirm { default: bool },
    Input { default: Option<String> },
    Secret,
}

impl Question {
    fn new(question: impl fmt::Display, instead: impl fmt::Display, kind: Kind) -> Self {
        Self {
            text: text(question),
            instead: text(instead),
            kind,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The answer which was given by typing this, or what is wanted if it isn't
    /// one.
    pub(crate) fn accept(&self, typed: &str) -> Result<String, &'static str> {
        let trimmed = typed.trim();

        match &self.kind {
            Kind::Confirm { default } => {
                let is = |names: &[&str]| names.iter().any(|n| trimmed.eq_ignore_ascii_case(n));

                let yes = if trimmed.is_empty() {
                    *default
                } else if is(&["y", YES]) {
                    true
                } else if is(&["n", NO]) {
                    false
                } else {
                    return Err(YES_OR_NO);
                };

                Ok(String::from(if yes { YES } else { NO }))
            }
            Kind::Input { default } if trimmed.is_empty() => default.clone().ok_or(NOTHING_TYPED),
            Kind::Input { .. } => Ok(trimmed.to_owned()),
            Kind::Secret if typed.is_empty() => Err(NOTHING_TYPED),
            Kind::Secret => Ok(typed.to_owned()),
        }
    }

    /// The error for where nobody can answer.
    pub(crate) fn without_terminal(&self) -> Error {
        self.error(Message::NoTerminal)
    }

    fn error(&self, message: Message) -> Error {
        let question = Error::from(Message::Question {
            question: self.text.clone(),
            instead: self.instead.clone(),
        });

        match Err::<Infallible, _>(question).context(message) {
            Err(error) => error,
        }
    }

    fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::Secret)
    }

    /// The line which asks, after the columns every line starts with.
    fn line(&self, mut line: Line) -> Line {
        line.push(Role::Strong, &self.text);

        let enter = match &self.kind {
            Kind::Confirm { default: true } => "Y/n",
            Kind::Confirm { default: false } => "y/N",
            Kind::Input { default } => default.as_deref().unwrap_or_default(),
            Kind::Secret => "",
        };

        if !enter.is_empty() {
            line.push(Role::Plain, " ")
                .push(Role::Dim, format!("[{enter}]"));
        }

        line
    }

    /// The line which stays once there is an answer.
    fn answered_line(&self, mut line: Line, answer: &str) -> Line {
        line.push(Role::Strong, &self.text);

        let answer = match &self.kind {
            Kind::Secret => "given",
            _ => answer,
        };

        if !answer.is_empty() {
            separate(&mut line);
            line.push(Role::Plain, answer);
        }

        line
    }

    fn ask(&self) -> Result<String, Error> {
        Current::get()
            .unwrap_or_else(app::alone)
            .ask(self, &|| false)
    }

    async fn ask_async(self) -> Result<String, Error> {
        let current = Current::get().unwrap_or_else(app::alone);

        if let Some(answer) = current.ask_async(&self) {
            let interrupt = Interrupt::current();

            return match select(pin!(interrupt.wait_async()), answer).await {
                Either::Left(_) => Err(Error::from(Message::Interrupted)),
                Either::Right((answer, _)) => answer,
            };
        }

        if !current.waits_for_answers() {
            return current.ask(&self, &|| false);
        }

        let (sender, answer) = oneshot::channel();

        // NB: No runtime is known which could wait for what is typed in a terminal.
        let asking = move || {
            let answer = current.ask(&self, &|| sender.is_canceled());
            _ = sender.send(answer);
        };

        thread::Builder::new()
            .name(String::from("fanfare question"))
            .spawn(asking)
            .context(Message::ReadingAnswer)?;

        answer
            .await
            .unwrap_or_else(|_| Err(Error::from(Message::NoAnswer)))
    }
}

/// A question which is asked from somewhere.
pub(crate) struct Asking<'a> {
    pub(crate) question: &'a Question,
    /// The task or step it is asked in, or `None` outside of one.
    pub(crate) node: Option<NodeId>,
    /// Whether the terminal was left to whoever asks already.
    pub(crate) has_terminal: bool,
}

/// Where what is typed comes from, which is a terminal.
pub(crate) trait Keyboard: Send + Sync {
    /// Wait for a line, without showing it if it `is_secret`.
    ///
    /// What was typed before this is thrown away, since that can't have been meant
    /// as an answer. It is given up on once `is_over`.
    fn read_line(&self, is_secret: bool, is_over: &dyn Fn() -> bool) -> io::Result<Typed>;

    /// Remember how the terminal is set up, for [`Keyboard::restore`].
    fn hold(&self);

    /// Set the terminal up as it was before it was changed. Can be called at any
    /// time, and by any thread.
    fn restore(&self);
}

/// What came of waiting for a line.
// NB: This can hold a secret, so it must not implement `Debug`.
#[cfg_attr(
    target_family = "wasm",
    expect(dead_code, reason = "there is no terminal")
)]
pub(crate) enum Typed {
    /// A line without its ending.
    Line(String),
    /// Something else used the terminal, so the question has to be asked again.
    Again,
    /// There is nothing more to read.
    End,
    /// It was given up on.
    Over,
}

/// Where the user is asked, by one at a time.
pub(crate) struct Desk {
    /// `None` if nobody can be asked.
    keyboard: Option<Box<dyn Keyboard>>,
    turns: Turns,
}

impl Desk {
    pub(crate) fn new(keyboard: Option<Box<dyn Keyboard>>) -> Self {
        Self {
            keyboard,
            turns: Turns::default(),
        }
    }

    pub(crate) fn has_terminal(&self) -> bool {
        self.keyboard.is_some()
    }

    /// Set the terminal up as it was, whatever is going on.
    pub(crate) fn restore(&self) {
        if let Some(keyboard) = &self.keyboard {
            keyboard.restore();
        }
    }

    pub(crate) fn stage<'a>(&'a self, terminal: &'a Terminal) -> Stage<'a> {
        Stage {
            desk: self,
            terminal,
        }
    }

    /// Ask something once it is its turn, and wait for an answer until `is_over`.
    ///
    /// `start` gives the start of its line and how many other tasks go on.
    pub(crate) fn ask(
        &self,
        terminal: &Terminal,
        asking: &Asking<'_>,
        is_over: &dyn Fn() -> bool,
        start: &dyn Fn() -> (Line, usize),
    ) -> Result<String, Error> {
        let question = asking.question;

        let Some(keyboard) = &self.keyboard else {
            return Err(question.without_terminal());
        };

        let turn = (!asking.has_terminal).then(|| self.turns.queue());

        if turn.as_ref().is_some_and(|turn| !turn.wait(is_over)) || is_over() {
            return Err(Error::from(Message::Interrupted));
        }

        // NB: This is dropped before the turn is over.
        let mut dialogue = Dialogue::new(question, terminal);

        loop {
            dialogue.ask(start());
            let typed = keyboard.read_line(question.is_secret(), is_over);

            if let Some(answer) = dialogue.hear(typed) {
                return answer;
            }
        }
    }

    /// The same as [`Desk::ask`] for a future, where `host` has the keyboard.
    ///
    /// It is given up on once this is dropped.
    pub(crate) async fn ask_async(
        &self,
        terminal: &Terminal,
        asking: &Asking<'_>,
        host: &dyn Host,
        is_over: impl Fn() -> bool,
        start: impl Fn() -> (Line, usize),
    ) -> Result<String, Error> {
        let question = asking.question;
        let turn = (!asking.has_terminal).then(|| self.turns.queue());

        if let Some(turn) = &turn {
            future::poll_fn(|cx| turn.poll(cx.waker())).await;
        }

        if is_over() {
            return Err(Error::from(Message::Interrupted));
        }

        // NB: This is dropped before the turn is over.
        let mut dialogue = Dialogue::new(question, terminal);

        loop {
            dialogue.ask(start());
            let typed = host.read_line(question.is_secret()).await;

            if let Some(answer) = dialogue.hear(Ok(typed.map_or(Typed::End, Typed::Line))) {
                return answer;
            }
        }
    }
}

/// A question which is asked until there is an answer. If this is dropped before
/// that, it is given up on.
struct Dialogue<'a> {
    question: &'a Question,
    suspended: Suspended<'a>,
    /// The start of the line it was last asked in.
    start: Line,
    /// What is wanted, if the last answer was refused.
    refused: Option<&'static str>,
}

impl<'a> Dialogue<'a> {
    fn new(question: &'a Question, terminal: &'a Terminal) -> Self {
        Self {
            question,
            suspended: terminal.suspend(),
            start: Line::default(),
            refused: None,
        }
    }

    fn ask(&mut self, (start, others): (Line, usize)) {
        // It could not be taken back otherwise.
        if self.suspended.is_live() && others > 0 {
            self.suspended.line(meanwhile_line(others));
        }

        if let Some(wanted) = self.refused {
            self.suspended.line(refused_line(wanted));
        }

        self.suspended.ask(self.question.line(start.clone()));
        self.start = start;
    }

    /// Returns `None` if it has to be asked again.
    fn hear(&mut self, typed: io::Result<Typed>) -> Option<Result<String, Error>> {
        let typed = match typed {
            Ok(Typed::Line(typed)) => typed,
            Ok(Typed::Again) => {
                self.suspended.give_up();
                return None;
            }
            Ok(Typed::End) => return Some(Err(self.question.error(Message::NoAnswer))),
            Ok(Typed::Over) => return Some(Err(Error::from(Message::Interrupted))),
            Err(error) => return Some(Err(error).context(Message::ReadingAnswer)),
        };

        let shown = (!self.question.is_secret()).then_some(typed.as_str());
        let answer = self.question.accept(&typed);
        let line = answer.as_deref().ok();
        let line = line.map(|a| self.question.answered_line(self.start.clone(), a));
        self.suspended.answered(shown, line);

        match answer {
            Ok(answer) => Some(Ok(answer)),
            Err(wanted) => {
                self.refused = Some(wanted);
                None
            }
        }
    }
}

impl Drop for Dialogue<'_> {
    fn drop(&mut self) {
        self.suspended.give_up();
    }
}

/// What leaves the terminal to a program.
pub(crate) struct Stage<'a> {
    desk: &'a Desk,
    terminal: &'a Terminal,
}

impl<'a> Stage<'a> {
    /// Wait for a turn.
    fn hold(self) -> Held<'a> {
        let turn = self.desk.turns.queue();
        turn.wait(&|| false);
        self.held(turn)
    }

    async fn hold_async(self) -> Held<'a> {
        let turn = self.desk.turns.queue();
        future::poll_fn(|cx| turn.poll(cx.waker())).await;
        self.held(turn)
    }

    fn held(self, turn: Turn<'a>) -> Held<'a> {
        let suspended = self.terminal.suspend();

        if let Some(keyboard) = &self.desk.keyboard {
            keyboard.hold();
        }

        Held {
            desk: self.desk,
            _suspended: suspended,
            _turn: turn,
        }
    }
}

/// The terminal is left to a program until this is dropped.
struct Held<'a> {
    desk: &'a Desk,
    // NB: Fields are dropped in order, and the turn is to be over last.
    _suspended: Suspended<'a>,
    _turn: Turn<'a>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // A program which was killed can't do this itself.
        self.desk.restore();
    }
}

/// Who waits for the terminal, in order. It is the turn of the first one.
#[derive(Default)]
struct Turns {
    waiting: Mutex<Waiting>,
    /// Notified when a turn is over.
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    next: u64,
    queue: VecDeque<(u64, Option<Waker>)>,
}

impl Waiting {
    fn is_first(&self, id: u64) -> bool {
        self.queue.front().is_some_and(|(first, _)| *first == id)
    }
}

impl Turns {
    fn queue(&self) -> Turn<'_> {
        let mut waiting = self.lock();
        let id = waiting.next;
        waiting.next = id.wrapping_add(1);
        waiting.queue.push_back((id, None));
        Turn { turns: self, id }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A place in the queue, which is left when this is dropped.
struct Turn<'a> {
    turns: &'a Turns,
    id: u64,
}

impl Turn<'_> {
    /// Returns `false` if it was over before it was its turn.
    fn wait(&self, is_over: &dyn Fn() -> bool) -> bool {
        loop {
            // NB: This can lock anything, so it is asked without a lock.
            if is_over() {
                return false;
            }

            let waiting = self.turns.lock();

            if waiting.is_first(self.id) {
                return true;
            }

            let waited = self.turns.changed.wait_timeout(waiting, INTERVAL);
            drop(waited);
        }
    }

    fn poll(&self, waker: &Waker) -> Poll<()> {
        let mut waiting = self.turns.lock();

        if waiting.is_first(self.id) {
            return Poll::Ready(());
        }

        let own = waiting.queue.iter_mut().find(|(id, _)| *id == self.id);

        if let Some((_, own)) = own {
            *own = Some(waker.clone());
        }

        Poll::Pending
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let next = {
            let mut waiting = self.turns.lock();
            waiting.queue.retain(|(id, _)| *id != self.id);
            waiting
                .queue
                .front_mut()
                .and_then(|(_, waker)| waker.take())
        };

        self.turns.changed.notify_all();

        if let Some(waker) = next {
            waker.wake();
        }
    }
}
