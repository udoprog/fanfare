//! Questions to the user, and programs which need the terminal for themselves.
//!
//! Both go through a [`Desk`], which serves one at a time, and leave what is
//! drawn aside for as long as they take. What is typed comes from a
//! [`Keyboard`], which is passed in like everything else from the outside.

#[cfg(not(target_family = "wasm"))]
mod keyboard;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::fmt;
use std::future;
use std::io;
use std::mem;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::thread;
use std::time::Duration;

use because::Context;
use futures_channel::oneshot;
use futures_util::future::{Either, select};

#[cfg(not(target_family = "wasm"))]
pub(crate) use self::keyboard::keyboard;
use crate::describe::{Scope, text};
use crate::error::{Error, Message};
use crate::host::Host;
use crate::line::{Line, Role};
use crate::model::NodeId;
use crate::parallel::Interrupt;
use crate::render::{meanwhile_line, refused_line, separate};
use crate::terminal::{Suspended, Terminal};

/// How often whoever waits for the user looks whether that is still needed.
const INTERVAL: Duration = Duration::from_millis(50);

/// A question which is answered with yes or no, see [`Scope::confirm`].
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
/// A question which can do without an answer is asked with [`Confirm::ask_or`],
/// which goes on with a default instead, or with [`Confirm::try_ask`], which says
/// that nobody answered. [`Scope::can_ask`] says up front whether anyone would be
/// asked.
///
/// # Ctrl-C
///
/// Ctrl-C ends the question with an error. It is to be passed on, and the [`App`]
/// then ends with the exit code 130. While the application [reads input
/// itself](Interactive::reads_input), it ends the application right away instead.
///
/// # Tests
///
/// A test answers with [`Recorder::answer`]. Anything else it is asked fails as
/// it does without a terminal, or once the input ends if it is
/// [attended](crate::testing::Recorder::attended).
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use fanfare::{Error, Scope};
///
/// fn clean(scope: &Scope, yes: bool) -> Result<bool, Error> {
///     scope.step("removing old images").run(|scope| {
///         let question = "delete 14 images older than 90 days?";
///
///         if !yes && !scope.confirm(question, "pass `--yes` to agree to it").ask()? {
///             return Ok(false);
///         }
///
///         scope.result("14 images");
///         Ok(true)
///     })
/// }
///
/// let recorder = Recorder::new().answer("delete 14 images older than 90 days?", "y");
/// assert!(clean(&recorder, false)?);
/// # Ok::<_, Error>(())
/// ```
///
/// [`App`]: crate::App
/// [`Recorder::answer`]: crate::testing::Recorder::answer
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Confirm(Question);

impl Confirm {
    /// Have Enter alone mean yes, for what does no harm.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn may_open(scope: &Scope) -> Result<bool, Error> {
    ///     let question = scope.confirm("open the changelog?", "pass `--open` or `--no-open`");
    ///     question.default_yes().ask()
    /// }
    ///
    /// let recorder = Recorder::new().answer("open the changelog?", "");
    /// assert!(may_open(&recorder)?);
    /// # Ok::<_, Error>(())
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
    /// use fanfare::{Error, Scope};
    ///
    /// fn may_publish(scope: &Scope) -> Result<bool, Error> {
    ///     scope.confirm("publish 3 crates?", "pass `--yes` to publish them").ask()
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
    /// use fanfare::{Error, Scope};
    ///
    /// async fn may_publish(scope: Scope) -> Result<bool, Error> {
    ///     scope
    ///         .confirm("publish 3 crates?", "pass `--yes` to publish them")
    ///         .ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<bool, Error> {
        Ok(self.0.ask_async().await? == YES)
    }

    /// Ask, and tell where nobody answers, which is `None`.
    ///
    /// That is without a terminal, and once the input ends, also with
    /// [`Confirm::default_yes`], which is only what Enter means. What to do
    /// instead is then given as a hint, so that the user still learns how to
    /// choose.
    ///
    /// Use it where an answer is remembered, so that a question nobody answered
    /// stays open. Where a default will do, use [`Confirm::ask_or`].
    ///
    /// In a future use [`Confirm::try_ask_async`].
    ///
    /// # Errors
    ///
    /// Fails after Ctrl-C, and once the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn add_to_menu(scope: &Scope) -> Result<Option<bool>, Error> {
    ///     let question = scope.confirm("add ship to the menu?", "pass `--menu` to add it");
    ///     question.try_ask()
    /// }
    ///
    /// let recorder = Recorder::new().answer("add ship to the menu?", "n");
    /// assert_eq!(add_to_menu(&recorder)?, Some(false));
    /// // Once the answers run out it is as if the input ended.
    /// assert_eq!(add_to_menu(&recorder)?, None);
    /// # Ok::<_, Error>(())
    /// ```
    pub fn try_ask(self) -> Result<Option<bool>, Error> {
        let answer = self.0.ask();
        Ok(self.0.or(answer)?.map(|answer| answer == YES))
    }

    /// Ask, tell where nobody answers, and let others go on until there is an
    /// answer.
    ///
    /// This is [`Confirm::try_ask`] for a future. Any async runtime will do.
    ///
    /// # Errors
    ///
    /// Fails as [`Confirm::try_ask`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// async fn add_to_menu(scope: Scope) -> Result<Option<bool>, Error> {
    ///     scope
    ///         .confirm("add ship to the menu?", "pass `--menu` to add it")
    ///         .try_ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn try_ask_async(self) -> Result<Option<bool>, Error> {
        let answer = self.0.clone().ask_async().await;
        Ok(self.0.or(answer)?.map(|answer| answer == YES))
    }

    /// Ask, or go on with `fallback` where nobody answers.
    ///
    /// That is without a terminal, and once the input ends. What to do instead
    /// is then given as a hint, so that the user still learns how to choose.
    ///
    /// In a future use [`Confirm::ask_or_async`].
    ///
    /// # Errors
    ///
    /// Fails after Ctrl-C, and once the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn add_to_menu(scope: &Scope) -> Result<bool, Error> {
    ///     let question = scope.confirm("add ship to the menu?", "pass `--menu` to add it");
    ///     question.ask_or(false)
    /// }
    ///
    /// let recorder = Recorder::new();
    /// assert!(!add_to_menu(&recorder)?);
    /// assert_eq!(recorder.end().hints(), ["pass `--menu` to add it"]);
    /// # Ok::<_, Error>(())
    /// ```
    pub fn ask_or(self, fallback: bool) -> Result<bool, Error> {
        Ok(self.try_ask()?.unwrap_or(fallback))
    }

    /// Ask, or go on with `fallback` where nobody answers, and let others go on
    /// until there is an answer.
    ///
    /// This is [`Confirm::ask_or`] for a future. Any async runtime will do.
    ///
    /// # Errors
    ///
    /// Fails as [`Confirm::ask_or`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// async fn add_to_menu(scope: Scope) -> Result<bool, Error> {
    ///     scope
    ///         .confirm("add ship to the menu?", "pass `--menu` to add it")
    ///         .ask_or_async(false)
    ///         .await
    /// }
    /// ```
    pub async fn ask_or_async(self, fallback: bool) -> Result<bool, Error> {
        Ok(self.try_ask_async().await?.unwrap_or(fallback))
    }
}

/// A question which is answered by typing something, such as a name, see
/// [`Scope::input`].
///
/// See [`Confirm`] for what all questions have in common, and [`Secret`] for what
/// nobody should see.
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use fanfare::{Error, Scope};
///
/// fn version(scope: &Scope, next: &str) -> Result<String, Error> {
///     let question = scope.input("which version?", "pass `--version`");
///     question.default(next).ask()
/// }
///
/// let recorder = Recorder::new()
///     .answer("which version?", "2.0.0")
///     .answer("which version?", "");
///
/// assert_eq!(version(&recorder, "1.8.3")?, "2.0.0");
/// assert_eq!(version(&recorder, "1.8.3")?, "1.8.3");
/// # Ok::<_, Error>(())
/// ```
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Input(Question);

impl Input {
    /// Set what Enter alone means, which is shown with the question.
    ///
    /// This can be empty, for an answer which can be left out.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Input, Scope};
    ///
    /// fn version(scope: &Scope) -> Input {
    ///     scope.input("which version?", "pass `--version`").default("1.8.3")
    /// }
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
    /// use fanfare::{Error, Scope};
    ///
    /// fn name(scope: &Scope) -> Result<String, Error> {
    ///     scope.input("what is it called?", "pass `--name`").ask()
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
    /// use fanfare::{Error, Scope};
    ///
    /// async fn name(scope: Scope) -> Result<String, Error> {
    ///     scope.input("what is it called?", "pass `--name`").ask_async().await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<String, Error> {
        self.0.ask_async().await
    }

    /// Ask, and tell where nobody answers, which is `None`.
    ///
    /// That is without a terminal, and once the input ends, also with a
    /// [`Input::default`], which is only what Enter means. What to do instead is
    /// then given as a hint, as with [`Confirm::try_ask`].
    ///
    /// In a future use [`Input::try_ask_async`].
    ///
    /// # Errors
    ///
    /// Fails after Ctrl-C, and once the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn package(scope: &Scope) -> Result<Option<String>, Error> {
    ///     scope.input("which package?", "pass `--package`").try_ask()
    /// }
    ///
    /// let recorder = Recorder::new().answer("which package?", "ship");
    /// assert_eq!(package(&recorder)?.as_deref(), Some("ship"));
    /// // Once the answers run out it is as if the input ended.
    /// assert_eq!(package(&recorder)?, None);
    /// # Ok::<_, Error>(())
    /// ```
    pub fn try_ask(self) -> Result<Option<String>, Error> {
        let answer = self.0.ask();
        self.0.or(answer)
    }

    /// Ask, tell where nobody answers, and let others go on until there is an
    /// answer.
    ///
    /// This is [`Input::try_ask`] for a future. Any async runtime will do.
    ///
    /// # Errors
    ///
    /// Fails as [`Input::try_ask`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// async fn package(scope: Scope) -> Result<Option<String>, Error> {
    ///     scope
    ///         .input("which package?", "pass `--package`")
    ///         .try_ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn try_ask_async(self) -> Result<Option<String>, Error> {
        let answer = self.0.clone().ask_async().await;
        self.0.or(answer)
    }

    /// Ask, or go on with `fallback` where nobody answers.
    ///
    /// That is without a terminal, and once the input ends. What to do instead
    /// is then given as a hint, as with [`Confirm::ask_or`].
    ///
    /// In a future use [`Input::ask_or_async`].
    ///
    /// # Errors
    ///
    /// Fails after Ctrl-C, and once the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn package(scope: &Scope, guess: &str) -> Result<String, Error> {
    ///     scope.input("which package?", "pass `--package`").ask_or(guess)
    /// }
    ///
    /// let recorder = Recorder::new();
    /// assert_eq!(package(&recorder, "ship")?, "ship");
    /// # Ok::<_, Error>(())
    /// ```
    pub fn ask_or(self, fallback: impl fmt::Display) -> Result<String, Error> {
        Ok(self.try_ask()?.unwrap_or_else(|| text(fallback)))
    }

    /// Ask, or go on with `fallback` where nobody answers, and let others go on
    /// until there is an answer.
    ///
    /// This is [`Input::ask_or`] for a future. Any async runtime will do.
    ///
    /// # Errors
    ///
    /// Fails as [`Input::ask_or`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// async fn package(scope: Scope) -> Result<String, Error> {
    ///     scope
    ///         .input("which package?", "pass `--package`")
    ///         .ask_or_async("ship")
    ///         .await
    /// }
    /// ```
    pub async fn ask_or_async(self, fallback: impl fmt::Display) -> Result<String, Error> {
        let answer = self.try_ask_async().await?;
        Ok(answer.unwrap_or_else(|| text(fallback)))
    }
}

/// A question which is answered with something nobody should see, such as a
/// password, see [`Scope::secret`].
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
/// use fanfare::{Error, Scope};
///
/// fn login(scope: &Scope, registry: &str) -> Result<usize, Error> {
///     let question = format!("password for {registry}?");
///     let password = scope.secret(question, "set `REGISTRY_PASSWORD`").ask()?;
///     Ok(password.len())
/// }
///
/// let recorder = Recorder::new().answer("password for example.com?", "hunter2");
/// assert_eq!(login(&recorder, "example.com")?, 7);
/// assert!(!recorder.end().to_string().contains("hunter2"));
/// # Ok::<_, Error>(())
/// ```
#[derive(Clone, Debug)]
#[must_use = "nothing is asked until `ask` is called"]
pub struct Secret(Question);

impl Secret {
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
    /// use fanfare::{Error, Scope};
    ///
    /// fn password(scope: &Scope) -> Result<String, Error> {
    ///     scope.secret("password for example.com?", "set `REGISTRY_PASSWORD`").ask()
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
    /// use fanfare::{Error, Scope};
    ///
    /// async fn password(scope: Scope) -> Result<String, Error> {
    ///     scope
    ///         .secret("password for example.com?", "set `REGISTRY_PASSWORD`")
    ///         .ask_async()
    ///         .await
    /// }
    /// ```
    pub async fn ask_async(self) -> Result<String, Error> {
        self.0.ask_async().await
    }
}

/// Questions, and programs which need the terminal.
impl Scope {
    /// Whether a question asked here would be put to someone.
    ///
    /// That is where stdin and stderr are a terminal, and not once the task or
    /// step this is has ended. In a [`Host`](crate::host::Host) it is where it has a
    /// keyboard, and there only futures can ask. A
    /// [`Recorder`](crate::testing::Recorder) can once it is given an answer or
    /// [attended](crate::testing::Recorder::attended).
    ///
    /// Use it to pick another way up front, such as listing what could be chosen
    /// in an error. To go on with a default where nobody answers, use
    /// [`Confirm::ask_or`] or [`Input::ask_or`] instead. It doesn't foresee that
    /// the input ends, which [`Confirm::try_ask`] and [`Input::try_ask`] tell.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Error, Scope};
    ///
    /// fn entrypoint(scope: &Scope, candidates: &[&str]) -> Result<String, String> {
    ///     if !scope.can_ask() {
    ///         return Err(format!("pass `--entry`, one of: {}", candidates.join(", ")));
    ///     }
    ///
    ///     let question = scope.input("which program?", "pass `--entry`");
    ///     question.ask().map_err(|error| error.to_string())
    /// }
    ///
    /// let error = entrypoint(&Recorder::new(), &["ship", "shipd"]).unwrap_err();
    /// assert_eq!(error, "pass `--entry`, one of: ship, shipd");
    ///
    /// let recorder = Recorder::new().answer("which program?", "shipd");
    /// assert_eq!(entrypoint(&recorder, &["ship", "shipd"]).as_deref(), Ok("shipd"));
    /// ```
    pub fn can_ask(&self) -> bool {
        !self.is_over() && self.sink().can_ask()
    }

    /// Make a question which is answered with yes or no, where `instead` says what
    /// to do where nobody can answer.
    ///
    /// Enter alone means no, unless [`Confirm::default_yes`] is called.
    ///
    /// It is asked with [`Confirm::ask`] or [`Confirm::ask_async`], and fails once
    /// the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// fn clean(scope: &Scope, yes: bool) -> Result<(), Error> {
    ///     let question = "delete 14 images older than 90 days?";
    ///
    ///     if !yes && !scope.confirm(question, "pass `--yes` to agree to it").ask()? {
    ///         scope.step("deleting images").skip("not agreed to");
    ///         return Ok(());
    ///     }
    ///
    ///     scope.step("deleting images").run(|_| Ok(()))
    /// }
    /// ```
    pub fn confirm(&self, question: impl fmt::Display, instead: impl fmt::Display) -> Confirm {
        let kind = Kind::Confirm { default: false };
        Confirm(Question::new(self, question, instead, kind))
    }

    /// Make a question which is answered by typing something, where `instead` says
    /// what to do where nobody can answer.
    ///
    /// Something has to be typed, so Enter alone asks again, unless
    /// [`Input::default`] is called.
    ///
    /// It is asked with [`Input::ask`] or [`Input::ask_async`], and fails once the
    /// task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// fn version(scope: &Scope, next: &str) -> Result<String, Error> {
    ///     let question = scope.input("which version?", "pass `--version`");
    ///     question.default(next).ask()
    /// }
    /// ```
    pub fn input(&self, question: impl fmt::Display, instead: impl fmt::Display) -> Input {
        let kind = Kind::Input { default: None };
        Input(Question::new(self, question, instead, kind))
    }

    /// Make a question which is answered with something nobody should see, where
    /// `instead` says what to do where nobody can answer.
    ///
    /// Something has to be typed, so Enter alone asks again.
    ///
    /// It is asked with [`Secret::ask`] or [`Secret::ask_async`], and fails once
    /// the task or step this belongs to is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Error, Scope};
    ///
    /// fn password(scope: &Scope, registry: &str) -> Result<String, Error> {
    ///     let question = format!("password for {registry}?");
    ///     scope.secret(question, "set `REGISTRY_PASSWORD`").ask()
    /// }
    /// ```
    pub fn secret(&self, question: impl fmt::Display, instead: impl fmt::Display) -> Secret {
        Secret(Question::new(self, question, instead, Kind::Secret))
    }

    /// Leave the terminal to a program which needs it for itself, such as an
    /// editor, `ssh` or `sudo`, until what this returns is dropped.
    ///
    /// What is running makes way and goes on behind it, as with a
    /// [question](Confirm). This blocks until it is its turn, as a question does.
    /// In a future use [`Scope::interactive_async`].
    ///
    /// Until it is dropped, only this and what is started in it can ask questions
    /// or call this again, and doesn't wait for its turn to do so. Anything else
    /// waits, so don't wait for that in the meantime.
    ///
    /// This doesn't fail without a terminal, since most programs can do without.
    ///
    /// # Ctrl-C
    ///
    /// A program which is started gets the same Ctrl-C and handles it as it sees
    /// fit, while the application is only asked to stop, as otherwise. Where
    /// your own code reads input, see [`Interactive::reads_input`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    /// use std::path::Path;
    /// use std::process::Command;
    ///
    /// use fanfare::Scope;
    ///
    /// fn edit(scope: &Scope, path: &Path) -> io::Result<()> {
    ///     let terminal = scope.interactive();
    ///     let status = Command::new("vi").arg(path).status()?;
    ///     drop(terminal);
    ///
    ///     if !status.success() {
    ///         return Err(io::Error::other(format!("`vi` ended with {status}")));
    ///     }
    ///
    ///     scope.result("saved");
    ///     Ok(())
    /// }
    /// ```
    pub fn interactive(&self) -> Interactive {
        Interactive(self.stage().map(|stage| {
            let id = stage.hold(self.path());
            (self.clone(), id)
        }))
    }

    /// Leave the terminal to a program, and let others go on until it is its turn.
    ///
    /// This is [`Scope::interactive`] for a future. Any async runtime will do.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// async fn edit(
    ///     scope: Scope,
    ///     editor: impl Future<Output = io::Result<()>>,
    /// ) -> io::Result<()> {
    ///     let _terminal = scope.interactive_async().await;
    ///     editor.await
    /// }
    /// ```
    pub async fn interactive_async(&self) -> Interactive {
        let Some(stage) = self.stage() else {
            return Interactive(None);
        };

        let id = stage.hold_async(self.path()).await;
        Interactive(Some((self.clone(), id)))
    }

    fn stage(&self) -> Option<Stage<'_>> {
        self.sink().stage()
    }
}

/// The terminal, which is left to a program until this is dropped.
///
/// See [`Scope::interactive`], which this is returned by.
///
/// # Examples
///
/// ```
/// use std::io;
/// use std::process::{Command, ExitStatus};
///
/// use fanfare::{Interactive, Scope};
///
/// fn login(host: &str, _terminal: &Interactive) -> io::Result<ExitStatus> {
///     Command::new("ssh").arg(host).status()
/// }
///
/// fn login_to_all(scope: &Scope, hosts: &[&str]) -> io::Result<()> {
///     let terminal = scope.interactive();
///
///     for host in hosts {
///         login(host, &terminal)?;
///     }
///
///     Ok(())
/// }
/// ```
#[must_use = "the terminal is taken back once this is dropped"]
pub struct Interactive(
    /// Who has the terminal and which turn that is, or `None` if there is nothing
    /// to make way.
    Option<(Scope, u64)>,
);

impl Interactive {
    /// Say that it is your own code which reads input, and not a program.
    ///
    /// Until this is dropped the first Ctrl-C ends the application right away,
    /// with the exit code 130. A blocking read of stdin would otherwise go on
    /// until the second one. A program which handles Ctrl-C itself would be left
    /// running, so don't use this for one.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// fn read_token(scope: &Scope) -> io::Result<String> {
    ///     let _terminal = scope.interactive().reads_input();
    ///     let mut token = String::new();
    ///     io::stdin().read_line(&mut token)?;
    ///     Ok(token.trim().to_owned())
    /// }
    /// ```
    pub fn reads_input(self) -> Self {
        if let Some((scope, id)) = &self.0
            && let Some(stage) = scope.stage()
        {
            stage.reads_input(*id);
        }

        self
    }
}

impl Drop for Interactive {
    fn drop(&mut self) {
        if let Some((scope, id)) = &self.0
            && let Some(stage) = scope.stage()
        {
            stage.end(*id);
        }
    }
}

impl fmt::Debug for Interactive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interactive").finish_non_exhaustive()
    }
}

const YES: &str = "yes";
const NO: &str = "no";

const YES_OR_NO: &str = "answer `y` or `n`";
const NOTHING_TYPED: &str = "this needs an answer";

#[derive(Clone, Debug)]
pub(crate) struct Question {
    /// Where it is asked.
    scope: Scope,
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
    fn new(
        scope: &Scope,
        question: impl fmt::Display,
        instead: impl fmt::Display,
        kind: Kind,
    ) -> Self {
        Self {
            scope: scope.clone(),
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

    /// The error for where the input ended before there was an answer.
    pub(crate) fn input_ended(&self) -> Error {
        self.error(Message::NoAnswer)
    }

    /// The answer, or `None` where nobody gave one, which is then hinted at.
    fn or(&self, answer: Result<String, Error>) -> Result<Option<String>, Error> {
        match answer {
            Ok(answer) => Ok(Some(answer)),
            Err(error) if error.is_unanswered() => {
                // NB: Where nobody could answer, Ctrl-C doesn't end a question.
                if self.scope.is_stopped() {
                    return Err(Error::from(Message::Interrupted));
                }

                if !self.instead.is_empty() {
                    self.scope.hint(&self.instead);
                }

                Ok(None)
            }
            Err(error) => Err(error),
        }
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

    fn asking(&self) -> Asking<'_> {
        Asking {
            question: self,
            node: self.scope.node(),
            path: self.scope.path(),
        }
    }

    fn ask(&self) -> Result<String, Error> {
        self.ask_unless(&|| false)
    }

    /// Ask, and give up on it once `is_dropped`.
    fn ask_unless(&self, is_dropped: &dyn Fn() -> bool) -> Result<String, Error> {
        let scope = &self.scope;

        if scope.is_over() {
            return Err(self.given_up());
        }

        // NB: The sink only knows about its own interrupt.
        let is_interrupted = || scope.stopped_by().is_some_and(Interrupt::is_set);
        let is_over = || is_dropped() || is_interrupted() || scope.is_over();
        self.answered(scope.sink().ask(self.asking(), &is_over))
    }

    async fn ask_async(self) -> Result<String, Error> {
        let scope = &self.scope;

        if scope.is_over() {
            return Err(self.given_up());
        }

        if let Some(answer) = scope.sink().ask_async(self.asking()) {
            let interrupt = scope.stopped_by().cloned().unwrap_or_default();

            return match select(pin!(interrupt.wait_async()), answer).await {
                Either::Left(_) => Err(Error::from(Message::Interrupted)),
                Either::Right((answer, _)) => self.answered(answer),
            };
        }

        if !scope.sink().waits_for_answers() {
            return self.ask();
        }

        let (sender, answer) = oneshot::channel();

        // NB: No runtime is known which could wait for what is typed in a terminal.
        let asking = move || {
            let answer = self.ask_unless(&|| sender.is_canceled());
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

    /// Tell a question which was given up on since its scope is over apart from
    /// one which was interrupted. Only the latter ends the run as Ctrl-C does.
    fn answered(&self, answer: Result<String, Error>) -> Result<String, Error> {
        match answer {
            Err(error) if error.is_interrupted() && self.scope.is_over() => Err(self.given_up()),
            answer => answer,
        }
    }

    /// The error for a question in something which is over.
    fn given_up(&self) -> Error {
        if self.scope.is_stopped() {
            return Error::from(Message::Interrupted);
        }

        self.error(Message::AskedTooLate)
    }
}

/// A question which is asked from somewhere.
pub(crate) struct Asking<'a> {
    pub(crate) question: &'a Question,
    /// The task or step it is asked in, or `None` outside of one.
    pub(crate) node: Option<NodeId>,
    /// That task or step, after those it was started in.
    pub(crate) path: &'a Arc<[NodeId]>,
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

    /// Whether the application reads input itself, see
    /// [`Interactive::reads_input`].
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn is_reading_input(&self) -> bool {
        self.turns
            .lock()
            .queue
            .iter()
            .any(|place| place.reads_input)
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

        let turn = self.turns.queue(asking.path, Use::Question);

        if !turn.wait(is_over) || is_over() {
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
        let turn = self.turns.queue(asking.path, Use::Question);
        turn.wait_async().await;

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
            Ok(Typed::End) => return Some(Err(self.question.input_ended())),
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

impl Stage<'_> {
    /// Wait for a turn of who is at `path`, and give its id. It is over once that
    /// is given to [`Stage::end`].
    fn hold(&self, path: &Arc<[NodeId]>) -> u64 {
        let turn = self.desk.turns.queue(path, Use::Program);
        turn.wait(&|| false);
        self.start(turn)
    }

    async fn hold_async(&self, path: &Arc<[NodeId]>) -> u64 {
        let turn = self.desk.turns.queue(path, Use::Program);
        turn.wait_async().await;
        self.start(turn)
    }

    fn start(&self, turn: Turn<'_>) -> u64 {
        self.terminal.pause();

        if let Some(keyboard) = &self.desk.keyboard {
            keyboard.hold();
        }

        turn.keep()
    }

    fn reads_input(&self, id: u64) {
        self.desk.turns.reads_input(id);
    }

    fn end(&self, id: u64) {
        // A program which was killed can't do this itself.
        self.desk.restore();

        // That of another program is remembered for both.
        if let Some(keyboard) = &self.desk.keyboard
            && self.desk.turns.is_left_to_another(id)
        {
            keyboard.hold();
        }

        self.terminal.resume();
        self.desk.turns.leave(id);
    }
}

/// Who uses the terminal and who waits for it, in order.
///
/// It is the turn of the first one once nobody uses it. While it is left to a
/// program, it is also the turn of the first one who is at or below whoever did
/// that, who would else wait for themselves. Either way only one question is
/// asked at a time.
#[derive(Default)]
struct Turns {
    waiting: Mutex<Waiting>,
    /// Notified when it can be the turn of somebody else.
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    next: u64,
    queue: Vec<Place>,
}

struct Place {
    id: u64,
    /// Whose it is, as [`Scope::path`] has it.
    path: Arc<[NodeId]>,
    usage: Use,
    has_turn: bool,
    /// Set by [`Interactive::reads_input`].
    reads_input: bool,
    waker: Option<Waker>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Question,
    Program,
}

impl Place {
    /// Whether `other` is the same task or step or below it. Everything is below
    /// what is outside of any.
    fn is_above(&self, other: &Self) -> bool {
        self.path
            .last()
            .is_none_or(|node| other.path.contains(node))
    }
}

impl Waiting {
    fn in_use(&self) -> impl Iterator<Item = &Place> {
        self.queue.iter().filter(|place| place.has_turn)
    }

    /// Whose turn it is, out of those who wait for it.
    fn up_next(&mut self) -> Option<&mut Place> {
        if self.in_use().any(|place| place.usage == Use::Question) {
            return None;
        }

        let is_free = self.in_use().next().is_none();

        let index = self.queue.iter().position(|place| {
            !place.has_turn && (is_free || self.in_use().any(|user| user.is_above(place)))
        })?;

        self.queue.get_mut(index)
    }
}

impl Turns {
    fn queue(&self, path: &Arc<[NodeId]>, usage: Use) -> Turn<'_> {
        let mut waiting = self.lock();
        let id = waiting.next;
        waiting.next = id.wrapping_add(1);

        waiting.queue.push(Place {
            id,
            path: path.clone(),
            usage,
            has_turn: false,
            reads_input: false,
            waker: None,
        });

        Turn { turns: self, id }
    }

    /// Start the turn of `id`, or give `waiting` back if it has to wait.
    fn start<'a>(
        &self,
        mut waiting: MutexGuard<'a, Waiting>,
        id: u64,
    ) -> Result<(), MutexGuard<'a, Waiting>> {
        match waiting.up_next() {
            Some(place) if place.id == id => place.has_turn = true,
            _ => return Err(waiting),
        }

        // It can be the turn of those below it now.
        self.notify(waiting);
        Ok(())
    }

    /// Whether the terminal is left to a program other than that of `id`.
    fn is_left_to_another(&self, id: u64) -> bool {
        let waiting = self.lock();
        let is_another = |place: &Place| place.id != id && place.usage == Use::Program;
        waiting.in_use().any(is_another)
    }

    fn reads_input(&self, id: u64) {
        let mut waiting = self.lock();

        if let Some(place) = waiting.queue.iter_mut().find(|place| place.id == id) {
            place.reads_input = true;
        }
    }

    fn leave(&self, id: u64) {
        let mut waiting = self.lock();
        let index = waiting.queue.iter().position(|place| place.id == id);
        let left = index.map(|index| waiting.queue.remove(index));
        self.notify(waiting);
        drop(left);
    }

    fn notify(&self, mut waiting: MutexGuard<'_, Waiting>) {
        let waker = waiting.up_next().and_then(|place| place.waker.take());

        // NB: A waker can run anything, so the lock must be gone by then.
        drop(waiting);
        self.changed.notify_all();

        if let Some(waker) = waker {
            waker.wake();
        }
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

            let Err(waiting) = self.turns.start(self.turns.lock(), self.id) else {
                return true;
            };

            let waited = self.turns.changed.wait_timeout(waiting, INTERVAL);
            drop(waited);
        }
    }

    async fn wait_async(&self) {
        future::poll_fn(|cx| self.poll(cx.waker())).await;
    }

    fn poll(&self, waker: &Waker) -> Poll<()> {
        let Err(mut waiting) = self.turns.start(self.turns.lock(), self.id) else {
            return Poll::Ready(());
        };

        let own = waiting.queue.iter_mut().find(|place| place.id == self.id);

        if let Some(own) = own {
            own.waker = Some(waker.clone());
        }

        Poll::Pending
    }

    /// Have it last until [`Turns::leave`] is called with the returned id.
    fn keep(self) -> u64 {
        let id = self.id;
        mem::forget(self);
        id
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.turns.leave(self.id);
    }
}
