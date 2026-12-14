//! Commands which keep running.

use std::fmt;
use std::ops::Deref;

use crate::describe::{Group, Node, Scope, Step, text};
use crate::model::{Change, Current, Outcome};
use crate::report::AnyError;

/// A command which keeps running until it is told to stop, such as a server
/// which builds a site again whenever a file changes.
///
/// This only describes it: watching files, serving and waiting are up to the
/// application. The user sees where it can be reached, what started a build and
/// how that went, and that the last good build is still served if one fails.
///
/// What a build fails with is told by the build, so the application goes on
/// rather than passing the error on.
///
/// The user ends such a command with Ctrl-C, after which the application calls
/// [`ok`]. It ends just as well with an error which comes after that. It is
/// cancelled if it is dropped before it was ended with [`ok`], [`fail_with`],
/// [`end`] or [`run`]. It is always a task of its own, even if it is started from
/// the scope of another one.
///
/// What is said about the command itself goes through its [`Scope`], which this
/// dereferences to.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::Scope;
///
/// /// Waits for each of the changes, until the user has had enough.
/// fn serve(scope: &Scope, changes: impl Iterator<Item = String>) -> io::Result<()> {
///     scope.watch("serve").run(|watch| {
///         watch.build("build").run(build)?;
///         watch.serving("http://127.0.0.1:8080");
///
///         for path in changes {
///             let again = watch.rebuild("build", format_args!("{path} changed"));
///             _ = again.run(build);
///         }
///
///         Ok(())
///     })
/// }
///
/// fn build(scope: &Scope) -> io::Result<()> {
///     scope.step("rendering").run(|scope| {
///         scope.progress(48, 48);
///         Ok(())
///     })
/// }
/// ```
///
/// [`ok`]: Watch::ok
/// [`fail_with`]: Watch::fail_with
/// [`end`]: Watch::end
/// [`run`]: Watch::run
#[must_use = "the command is cancelled if this is dropped"]
pub struct Watch(Node);

impl Watch {
    /// Start a command which keeps running, named by what it does.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Watch;
    ///
    /// let watch = Watch::start("serve");
    /// watch.ok();
    /// ```
    pub fn start(name: impl fmt::Display) -> Self {
        Scope::current().watch(name)
    }

    pub(crate) fn start_in(scope: &Scope, name: impl fmt::Display) -> Self {
        // NB: It isn't a part of what it is started in, so unlike a step it
        // would be told about.
        if scope.0.as_ref().is_some_and(Current::is_over) {
            return Self(Node::ignored(scope));
        }

        let name = text(name);
        let group = Group::start_in(scope.0.clone(), None, &name, Some(1));
        let mut node = group.start_node(|id, group| Change::WatchStarted { id, group, name });
        node.group = Some(group);
        Self(node)
    }

    /// Say where it can be reached from now on.
    ///
    /// Call this once for each address, if there are several.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    /// use std::net::TcpListener;
    ///
    /// use fanfare::Watch;
    ///
    /// fn serve(watch: &Watch) -> io::Result<()> {
    ///     let listener = TcpListener::bind("127.0.0.1:0")?;
    ///     watch.serving(format_args!("http://{}", listener.local_addr()?));
    ///     Ok(())
    /// }
    /// ```
    pub fn serving(&self, address: impl fmt::Display) {
        self.up(|| Some(text(address)));
    }

    /// Say that from now on it waits for changes whenever nothing is built.
    ///
    /// This is for a command without an address, which [`Watch::serving`] is
    /// for. It returns right away.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Watch;
    ///
    /// fn build(watch: &Watch) {
    ///     watch.build("build").ok();
    ///     watch.waiting();
    /// }
    /// ```
    pub fn waiting(&self) {
        self.up(|| None);
    }

    /// Start a build which nothing in particular is the reason for, such as the
    /// first one.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Watch;
    ///
    /// fn serve(watch: &Watch) -> io::Result<()> {
    ///     watch.build("build").run(|scope| {
    ///         scope.result("48 pages");
    ///         Ok(())
    ///     })
    /// }
    /// ```
    pub fn build(&self, name: impl fmt::Display) -> Step {
        self.start_build(name, || None)
    }

    /// Start a build because of something, and say what that was in a few words.
    ///
    /// Use [`Step::skip`] if it turns out that there is nothing to build.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Watch;
    ///
    /// fn changed(watch: &Watch, path: &str) -> io::Result<()> {
    ///     let build = watch.rebuild("build", format_args!("{path} changed"));
    ///
    ///     if !path.starts_with("docs/") {
    ///         build.skip("no page uses it");
    ///         return Ok(());
    ///     }
    ///
    ///     build.run(|scope| {
    ///         scope.result("1 page");
    ///         Ok(())
    ///     })
    /// }
    /// ```
    pub fn rebuild(&self, name: impl fmt::Display, trigger: impl fmt::Display) -> Step {
        self.start_build(name, || Some(text(trigger)))
    }

    /// Run `body` as all there is to this command.
    ///
    /// Returns what `body` does. The command fails if that is an error, and is
    /// cancelled if `body` panics.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// fn serve(scope: &Scope) -> io::Result<()> {
    ///     scope.watch("serve").run(|watch| {
    ///         watch.build("build").run(|_| io::Result::Ok(()))?;
    ///         watch.serving("http://127.0.0.1:8080");
    ///         Ok(())
    ///     })
    /// }
    /// ```
    pub fn run<T, E, M>(self, body: impl FnOnce(&Self) -> Result<T, E>) -> Result<T, E>
    where
        E: AnyError<M>,
    {
        let result = self.enter(|| body(&self));
        self.end(result)
    }

    /// Run a future as all there is to this command.
    ///
    /// Returns what `body` does. The command fails if that is an error, and is
    /// cancelled if the future is dropped before it is done.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Scope;
    ///
    /// async fn serve(scope: Scope) -> io::Result<()> {
    ///     scope
    ///         .watch("serve")
    ///         .run_async(async |watch| {
    ///             watch.build("build").run_async(async |_| io::Result::Ok(())).await?;
    ///             watch.serving("http://127.0.0.1:8080");
    ///             Ok(())
    ///         })
    ///         .await
    /// }
    /// ```
    pub async fn run_async<T, E, M>(
        self,
        body: impl AsyncFnOnce(&Self) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: AnyError<M>,
    {
        let result = self.follow(body(&self)).await;
        self.end(result)
    }

    /// End this by how it went, and return that.
    ///
    /// It was told to stop if `result` is `Ok`, and otherwise this does what
    /// [`Watch::fail_with`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::{Scope, Watch};
    ///
    /// fn serve(scope: &Scope) -> io::Result<()> {
    ///     let watch = scope.watch("serve");
    ///     let result = listen(&watch);
    ///     watch.end(result)
    /// }
    ///
    /// fn listen(watch: &Watch) -> io::Result<()> {
    ///     watch.serving("http://127.0.0.1:8080");
    ///     Ok(())
    /// }
    /// ```
    pub fn end<T, E, M>(self, result: Result<T, E>) -> Result<T, E>
    where
        E: AnyError<M>,
    {
        self.0.end_with(&result);
        result
    }

    /// End this, which was told to stop.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Watch;
    ///
    /// fn stop(watch: Watch) {
    ///     watch.ok();
    /// }
    /// ```
    pub fn ok(self) {
        self.0.end(Outcome::Ok);
    }

    /// End this, which can't go on because of `error`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::net::TcpListener;
    ///
    /// use fanfare::Watch;
    ///
    /// fn serve(watch: Watch) {
    ///     match TcpListener::bind("127.0.0.1:8080") {
    ///         Ok(..) => watch.ok(),
    ///         Err(error) => watch.fail_with(&error),
    ///     }
    /// }
    /// ```
    pub fn fail_with<M>(self, error: &impl AnyError<M>) {
        self.0.fail_with(error);
    }

    fn up(&self, address: impl FnOnce() -> Option<String>) {
        if let Some(current) = &self.0.scope.0
            && let Some(id) = current.node()
        {
            current.send(Change::Up {
                id,
                address: address(),
            });
        }
    }

    fn start_build(
        &self,
        name: impl fmt::Display,
        trigger: impl FnOnce() -> Option<String>,
    ) -> Step {
        Step(Node::start_below(self, |id, watch| Change::BuildStarted {
            id,
            watch,
            name: text(name),
            trigger: trigger(),
        }))
    }
}

impl Deref for Watch {
    type Target = Scope;

    fn deref(&self) -> &Scope {
        &self.0.scope
    }
}

impl fmt::Debug for Watch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::testing::{self, Outcome, record};

    #[test]
    fn nobody_to_tell() {
        let result = Watch::start("serve").run(|watch| {
            watch.serving("here");
            watch.waiting();
            watch.build("build").ok();
            watch.rebuild("build", "reason").run(|_| io::Result::Ok(1))
        });

        assert_eq!(result.unwrap(), 1);
    }

    #[test]
    fn is_a_task_of_its_own() {
        let (_, described) = record(|_| {
            crate::step("outer", || {
                let watch = Watch::start("serve");
                watch.build("build").ok();
                watch.ok();
                io::Result::Ok(())
            })
        });

        assert_eq!(described.task("serve").builds().len(), 1);
        assert!(described.task("outer").steps().is_empty());
    }

    #[test]
    fn dropping_cancels() {
        let (_, described) = record(|_| {
            let watch = Watch::start("serve");
            let _build = watch.build("build");
            drop(watch);
        });

        let task = described.task("serve");
        assert_eq!(task.outcome(), Outcome::Cancelled);
        assert_eq!(task.builds()[0].outcome(), Outcome::Cancelled);
    }

    #[test]
    fn futures_are_followed() {
        let mut future = pin!(testing::record_async(async |_| {
            Watch::start("serve")
                .run_async(async |watch| {
                    crate::warning("inside");
                    let build = watch.build("build");
                    build.run_async(async |_| io::Result::Ok(())).await?;
                    Err::<(), _>(io::Error::other("no"))
                })
                .await
        }));

        let poll = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));

        let Poll::Ready((result, described)) = poll else {
            panic!("nothing is waited for");
        };

        assert!(result.is_err());
        let task = described.task("serve");
        assert_eq!(task.error(), Some("no"));
        assert_eq!(task.warnings(), ["inside"]);
        assert_eq!(task.builds().len(), 1);
    }
}
