//! Running many tasks at once.

use std::collections::BTreeMap;
use std::fmt;
use std::future;
use std::iter::{self, Enumerate};
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Wake, Waker};
use std::thread;
use std::time::Duration;
use std::vec;

use futures_util::stream::{FuturesUnordered, StreamExt};

use crate::describe::{Group, Scope, Task, text};
use crate::error::{Error, Message};
use crate::host::Host;
use crate::model::Current;
use crate::report::AnyError;

/// Run the same thing for many items, each as a task of one group.
///
/// Each item comes with the name of its task, and the body is given the [`Scope`]
/// of that task. A task ends with what its body returns, as with [`Step::run`], and
/// an error is told by the task it failed. Call [`Scope::skip_task`] in the body if
/// it turns out that there is nothing to do.
///
/// Once the user presses Ctrl-C nothing new is started, and what runs is left to
/// end. See [`Group`] to start and end tasks by hand instead.
///
/// Made by [`Scope::parallel`], the tasks are a part of that scope. It can be that
/// of a task run by another of these.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::{Error, Scope};
///
/// fn upgrade_all(scope: &Scope, repos: &[&str]) -> Result<Vec<usize>, Error> {
///     scope
///         .parallel("upgrade")
///         .at_once(8)
///         .run(repos.iter().map(|repo| (repo, *repo)), upgrade)
///         .into_result()
/// }
///
/// fn upgrade(scope: &Scope, repo: &str) -> io::Result<usize> {
///     scope.activity(repo);
///     scope.result("3 files changed");
///     Ok(3)
/// }
/// ```
///
/// [`Step::run`]: crate::Step::run
#[derive(Debug)]
#[must_use = "nothing is done until this is run"]
pub struct Parallel {
    /// What it is a part of, or `None` for what is current where it is run.
    scope: Option<Scope>,
    name: String,
    at_once: usize,
    stop_on_failure: bool,
    interrupt: Option<Interrupt>,
}

impl Parallel {
    /// Name what is done, such as `upgrade`.
    ///
    /// It is a part of what is currently going on where it is run. Use
    /// [`Scope::parallel`] to say what it is a part of.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Parallel;
    ///
    /// let upgrade = Parallel::new("upgrade");
    /// ```
    pub fn new(name: impl fmt::Display) -> Self {
        let interrupt = Current::get().and_then(|current| current.interrupt().cloned());
        Self::with(None, name, interrupt)
    }

    /// One which is a part of `scope`.
    pub(crate) fn new_in(scope: &Scope, name: impl fmt::Display) -> Self {
        Self::with(Some(scope.clone()), name, None)
    }

    fn with(scope: Option<Scope>, name: impl fmt::Display, interrupt: Option<Interrupt>) -> Self {
        Self {
            scope,
            name: text(name),
            at_once: thread::available_parallelism().map_or(4, NonZero::get),
            stop_on_failure: false,
            interrupt,
        }
    }

    /// Run up to this many tasks at once, and always at least one.
    ///
    /// This is the number of CPUs unless it is set, or 4 where that isn't known.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::{Parallel, Scope};
    ///
    /// fn fetch(scope: &Scope) -> Parallel {
    ///     scope.parallel("fetch").at_once(32)
    /// }
    /// ```
    pub fn at_once(mut self, tasks: usize) -> Self {
        self.at_once = tasks.max(1);
        self
    }

    /// Start nothing new once a task has failed. What runs is left to end.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Outcome;
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    ///
    /// let outcomes = recorder
    ///     .parallel("publish")
    ///     .at_once(1)
    ///     .stop_on_failure()
    ///     .run([("core", 1), ("cli", 2)], |_, _| {
    ///         Err::<(), _>(io::Error::other("not logged in"))
    ///     });
    ///
    /// let mut outcomes = outcomes.into_iter();
    /// assert!(matches!(outcomes.next(), Some(Outcome::Failed(..))));
    /// assert!(matches!(outcomes.next(), Some(Outcome::NotStarted)));
    /// ```
    pub fn stop_on_failure(mut self) -> Self {
        self.stop_on_failure = true;
        self
    }

    /// Start nothing new once `interrupt` is set as well, and not only once the
    /// user presses Ctrl-C.
    ///
    /// In the tasks, [`Scope::interrupt`] is then set by either of the two, and
    /// what ends with an error after that is cancelled. The same goes for groups
    /// inside of them.
    ///
    /// Setting `interrupt` stops nothing outside of the group, and neither does
    /// setting that of a task, which sets `interrupt`. Ctrl-C doesn't
    /// set `interrupt` itself, so ask that of the task whether to stop.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing::Recorder;
    /// use fanfare::{Interrupt, Outcome};
    ///
    /// let recorder = Recorder::new();
    /// let interrupt = Interrupt::new();
    ///
    /// let outcomes = recorder
    ///     .parallel("upgrade")
    ///     .interrupt(&interrupt)
    ///     .run([("kick", ())], |scope, ()| {
    ///         interrupt.set();
    ///         assert!(scope.interrupt().is_set());
    ///         Err::<(), _>(io::Error::other("stopped"))
    ///     });
    ///
    /// assert!(matches!(outcomes.into_iter().next(), Some(Outcome::Cancelled(..))));
    /// ```
    pub fn interrupt(mut self, interrupt: &Interrupt) -> Self {
        self.interrupt = Some(interrupt.clone());
        self
    }

    /// Run `body` for each item, given the scope of its task, on as many threads as
    /// there are tasks at once.
    ///
    /// The thread which calls this is one of them. If `body` panics nothing new is
    /// started, and the panic goes on from here once what runs has ended.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::fs;
    ///
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    /// let paths = ["not/there", "not/there/either"];
    ///
    /// let error = recorder
    ///     .parallel("check")
    ///     .run(paths.map(|path| (path, path)), |_, path| fs::read(path))
    ///     .into_result()
    ///     .unwrap_err();
    ///
    /// assert_eq!(error.to_string(), "`not/there` and `not/there/either` failed");
    /// ```
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub fn run<N, I, T, E, M>(
        self,
        items: impl IntoIterator<Item = (N, I)>,
        body: impl Fn(&Scope, I) -> Result<T, E> + Sync,
    ) -> Outcomes<T, E>
    where
        N: fmt::Display,
        I: Send,
        T: Send,
        E: AnyError<M> + Send,
    {
        use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

        use crate::describe::inherit_in;

        let at_once = self.at_once;
        let (run, total, scope) = self.start(items);

        let work = || {
            let mut ended = Vec::new();

            while let Some(Next { at, task, item }) = run.next() {
                let result = catch_unwind(AssertUnwindSafe(|| task.enter(|| body(&task, item))));

                let result = result.unwrap_or_else(|panic| {
                    run.stop();
                    resume_unwind(panic)
                });

                ended.push((at, run.end(task, result)));
            }

            ended
        };

        let ended = thread::scope(|threads| {
            // The tasks are left to fewer threads if there can't be as many.
            let spawned = (1..at_once.min(total))
                .map_while(|_| {
                    thread::Builder::new()
                        .spawn_scoped(threads, inherit_in(&scope, work))
                        .ok()
                })
                .collect::<Vec<_>>();

            let mut ended = work();

            if let Some(host) = scope.0.as_ref().and_then(Current::host) {
                host.join();
            }

            for thread in spawned {
                ended.extend(thread.join().unwrap_or_else(|panic| resume_unwind(panic)));
            }

            ended
        });

        run.finish(ended)
    }

    /// Run the future `body` returns for each item, given the scope of its task.
    ///
    /// They are all polled as a part of this one, so any async runtime will do.
    /// Nothing is started before this is first polled, and the tasks which run
    /// are cancelled if it is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::{Error, Scope};
    ///
    /// async fn fetch(scope: Scope, url: &str) -> io::Result<usize> {
    ///     scope.activity(url);
    ///     Ok(url.len())
    /// }
    ///
    /// async fn fetch_all(scope: &Scope, urls: &[String]) -> Result<Vec<usize>, Error> {
    ///     scope
    ///         .parallel("fetch")
    ///         .run_async(urls.iter().map(|url| (url, url.as_str())), fetch)
    ///         .await
    ///         .into_result()
    /// }
    /// ```
    pub async fn run_async<N, I, T, E, M, F>(
        self,
        items: impl IntoIterator<Item = (N, I)>,
        body: impl Fn(Scope, I) -> F,
    ) -> Outcomes<T, E>
    where
        F: Future<Output = Result<T, E>>,
        N: fmt::Display,
        E: AnyError<M>,
    {
        let at_once = self.at_once;
        let (run, ..) = self.start(items);
        let mut ended = Vec::new();

        {
            let (run, body) = (&run, &body);
            let mut running = FuturesUnordered::new();

            loop {
                while running.len() < at_once {
                    let Some(Next { at, task, item }) = run.next() else {
                        break;
                    };

                    running.push(async move {
                        let future = task.enter(|| body(Scope::clone(&task), item));
                        let result = task.follow(future).await;
                        (at, run.end(task, result))
                    });
                }

                let Some(outcome) = running.next().await else {
                    break;
                };

                ended.push(outcome);
            }
        }

        run.finish(ended)
    }

    /// Returns how many tasks there are as well, and the scope they run in.
    fn start<N, I>(self, items: impl IntoIterator<Item = (N, I)>) -> (Run<I>, usize, Scope)
    where
        N: fmt::Display,
    {
        let items = items.into_iter().map(|(name, item)| (text(name), item));
        let items = items.collect::<Vec<_>>();
        let total = items.len();

        let scope = self.scope.unwrap_or_else(Scope::current);
        let current = scope.0.unwrap_or_else(Current::nobody);
        let parent = current.node();

        // NB: Where this runs can be in another group than where it was made.
        let interrupt = match (self.interrupt, current.interrupt()) {
            (Some(own), Some(around)) => own.within(around),
            (own, around) => own.or_else(|| around.cloned()).unwrap_or_default(),
        };

        let current = current.with_interrupt(interrupt.clone());
        let scope = Scope(Some(current.clone()));

        let run = Run {
            group: Group::start_in(Some(current), parent, self.name, Some(total)),
            waiting: Mutex::new(items.into_iter().enumerate()),
            interrupt,
            stop_on_failure: self.stop_on_failure,
            stopped: AtomicBool::new(false),
        };

        (run, total, scope)
    }
}

/// Tasks which are being run.
struct Run<I> {
    group: Group,
    waiting: Mutex<Enumerate<vec::IntoIter<(String, I)>>>,
    interrupt: Interrupt,
    stop_on_failure: bool,
    stopped: AtomicBool,
}

/// A task which was started.
struct Next<I> {
    at: At,
    task: Task,
    item: I,
}

/// Which of the items it is, and the name of its task.
type At = (usize, String);

impl<I> Run<I> {
    fn next(&self) -> Option<Next<I>> {
        if self.interrupt.is_set() || self.stopped.load(Ordering::Relaxed) {
            return None;
        }

        // Held until the task has started, so that they do in order.
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let (index, (name, item)) = waiting.next()?;

        Some(Next {
            task: self.group.task(&name),
            at: (index, name),
            item,
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn end<T, E, M>(&self, task: Task, result: Result<T, E>) -> Outcome<T, E>
    where
        E: AnyError<M>,
    {
        match result {
            Ok(value) => {
                task.ok();
                Outcome::Ok(value)
            }
            Err(error) => {
                if self.stop_on_failure {
                    self.stop();
                }

                if task.0.fail_or_cancel(&error) {
                    Outcome::Cancelled(error)
                } else {
                    Outcome::Failed(error)
                }
            }
        }
    }

    fn finish<T, E>(self, mut ended: Vec<(At, Outcome<T, E>)>) -> Outcomes<T, E> {
        let waiting = self.waiting.into_inner();
        let waiting = waiting.unwrap_or_else(PoisonError::into_inner);
        ended.extend(waiting.map(|(index, (name, _))| ((index, name), Outcome::NotStarted)));
        ended.sort_by_key(|((index, _), _)| *index);

        let (names, outcomes) = ended.into_iter().map(|((_, name), o)| (name, o)).unzip();
        Outcomes { names, outcomes }
    }
}

/// How a task run by [`Parallel`] ended.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::Outcome;
/// use fanfare::testing::Recorder;
///
/// let recorder = Recorder::new();
/// let outcomes = recorder.parallel("check").run([("kick", 1)], |_, n| io::Result::Ok(n));
///
/// for outcome in outcomes {
///     match outcome {
///         Outcome::Ok(value) => assert_eq!(value, 1),
///         Outcome::Failed(error) | Outcome::Cancelled(error) => return Err(error),
///         Outcome::NotStarted => {}
///     }
/// }
/// # Ok(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome<T, E> {
    /// It went well, or was [skipped](Scope::skip_task).
    Ok(T),
    /// It failed, which the user was told.
    Failed(E),
    /// It ended with an error after an interrupt, which is told as cancelled.
    Cancelled(E),
    /// It never ran, because of an interrupt or since another one failed.
    NotStarted,
}

/// How each of the tasks run by [`Parallel`] ended, in the order of the items.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::Outcome;
/// use fanfare::testing::Recorder;
///
/// let repos = ["kick", "trug"];
/// let recorder = Recorder::new();
///
/// let outcomes = recorder.parallel("check").run(repos.map(|r| (r, r)), |_, repo| {
///     if repo == "trug" {
///         return Err(io::Error::other("no license file"));
///     }
///
///     Ok(())
/// });
///
/// let good = repos.iter().zip(outcomes.iter());
/// let good = good.filter(|(_, outcome)| matches!(outcome, Outcome::Ok(..)));
/// assert_eq!(good.map(|(repo, _)| *repo).collect::<Vec<_>>(), ["kick"]);
/// ```
#[derive(Clone, Debug)]
#[must_use = "some of the tasks may have failed"]
pub struct Outcomes<T, E> {
    names: Vec<String>,
    outcomes: Vec<Outcome<T, E>>,
}

impl<T, E> Outcomes<T, E> {
    /// Go through the outcomes, in the order of the items.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::Outcome;
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    /// let outcomes = recorder.parallel("check").run([("kick", 1)], |_, n| io::Result::Ok(n));
    /// assert!(outcomes.iter().all(|outcome| matches!(outcome, Outcome::Ok(1))));
    /// ```
    pub fn iter(&self) -> impl Iterator<Item = &Outcome<T, E>> {
        self.outcomes.iter()
    }

    /// Get what every task returned, or an error unless all of them went well.
    /// That includes those which were [skipped](Scope::skip_task).
    ///
    /// The error says which tasks failed but not why, since the user was already
    /// told by the tasks.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io;
    ///
    /// use fanfare::testing::Recorder;
    ///
    /// let recorder = Recorder::new();
    ///
    /// let outcomes = recorder.parallel("check").run([("kick", 1), ("trug", 2)], |_, n| {
    ///     if n == 2 {
    ///         return Err(io::Error::other("no license file"));
    ///     }
    ///
    ///     Ok(n)
    /// });
    ///
    /// assert_eq!(outcomes.into_result().unwrap_err().to_string(), "`trug` failed");
    /// ```
    pub fn into_result(self) -> Result<Vec<T>, Error> {
        let mut values = Vec::with_capacity(self.outcomes.len());
        let mut failed = Vec::new();
        let mut interrupted = false;

        for (name, outcome) in self.names.into_iter().zip(self.outcomes) {
            match outcome {
                Outcome::Ok(value) => values.push(value),
                Outcome::Failed(..) => failed.push(format!("`{name}`")),
                // Nothing failed if only these are left, so it was an interrupt.
                Outcome::Cancelled(..) | Outcome::NotStarted => interrupted = true,
            }
        }

        if let Some(last) = failed.pop() {
            let tasks = if failed.is_empty() {
                last
            } else {
                format!("{} and {last}", failed.join(", "))
            };

            return Err(Error::from(Message::TasksFailed { tasks }));
        }

        if interrupted {
            return Err(Error::from(Message::Interrupted));
        }

        Ok(values)
    }
}

impl<T, E> IntoIterator for Outcomes<T, E> {
    type Item = Outcome<T, E>;
    type IntoIter = vec::IntoIter<Outcome<T, E>>;

    fn into_iter(self) -> Self::IntoIter {
        self.outcomes.into_iter()
    }
}

/// What tells [`Parallel`] to start nothing new, such as Ctrl-C.
///
/// [`Scope::interrupt`] is the one to ask whether to stop. Clones of this are one
/// and the same.
///
/// # Examples
///
/// ```
/// use std::io;
///
/// use fanfare::testing::Recorder;
/// use fanfare::{Interrupt, Outcome};
///
/// let recorder = Recorder::new();
/// let interrupt = Interrupt::new();
///
/// let outcomes = recorder
///     .parallel("upgrade")
///     .at_once(1)
///     .interrupt(&interrupt)
///     .run([("kick", 1), ("trug", 2)], |_, n| {
///         interrupt.set();
///         io::Result::Ok(n)
///     });
///
/// let mut outcomes = outcomes.into_iter();
/// assert!(matches!(outcomes.next(), Some(Outcome::Ok(1))));
/// assert!(matches!(outcomes.next(), Some(Outcome::NotStarted)));
/// ```
#[derive(Clone, Default)]
pub struct Interrupt {
    /// What setting this sets.
    own: Arc<State>,
    /// Those of what this is used in, any of which sets this too.
    around: Arc<[Arc<State>]>,
    /// What is waited in, if it comes from a scope which runs in one.
    host: Option<Arc<dyn Host>>,
}

impl fmt::Debug for Interrupt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interrupt")
            .field("is_set", &self.is_set())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct State {
    is_set: AtomicBool,
    waiting: Mutex<Waiting>,
}

/// Those who wait for it, by an id of their own.
#[derive(Debug, Default)]
struct Waiting {
    next: u64,
    wakers: BTreeMap<u64, Waker>,
}

impl State {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Wakes up a thread which is blocked.
#[derive(Default)]
struct Signal {
    is_woken: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    fn is_woken(&self) -> MutexGuard<'_, bool> {
        self.is_woken.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        *self.is_woken() = true;
        self.changed.notify_all();
    }
}

/// Forgets about one who no longer waits.
struct Registered<'a> {
    state: &'a State,
    id: Option<u64>,
}

impl Registered<'_> {
    fn register(&mut self, waker: &Waker) -> Poll<()> {
        let mut waiting = self.state.waiting();

        // NB: It is set before whoever waits is looked for, so this has to be
        // asked while nobody can.
        if self.state.is_set.load(Ordering::Relaxed) {
            return Poll::Ready(());
        }

        let id = *self.id.get_or_insert(waiting.next);
        waiting.next = waiting.next.max(id.saturating_add(1));
        waiting.wakers.insert(id, waker.clone());
        Poll::Pending
    }
}

/// Have `waker` woken by any of them, unless one is set already.
fn register(registered: &mut [Registered<'_>], waker: &Waker) -> Poll<()> {
    if registered.iter_mut().any(|r| r.register(waker).is_ready()) {
        return Poll::Ready(());
    }

    Poll::Pending
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let waker = self.state.waiting().wakers.remove(&id);
            drop(waker);
        }
    }
}

impl Interrupt {
    /// Make one which isn't set, and which nothing else sets.
    ///
    /// # Examples
    ///
    /// ```
    /// assert!(!fanfare::Interrupt::new().is_set());
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// The one which is set once the user presses Ctrl-C, when running in an
    /// [`App`].
    ///
    /// In a task of a group with [one of its own], that sets it as well. Threads
    /// and futures which run by themselves take part through [`inherit`] and
    /// [`inherit_async`].
    ///
    /// This is for applications with a scheduler of their own. [`Parallel`] uses
    /// it by itself. In a test, [`testing`] has one for what it records. Outside
    /// of both this is one which nothing else sets.
    ///
    /// [`App`]: crate::App
    /// [`inherit`]: crate::inherit
    /// [`inherit_async`]: crate::inherit_async
    /// [one of its own]: Parallel::interrupt
    /// [`testing`]: crate::testing#ctrl-c
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Interrupt;
    ///
    /// let interrupt = Interrupt::current();
    ///
    /// for name in ["api", "web"] {
    ///     if interrupt.is_set() {
    ///         break;
    ///     }
    ///
    ///     fanfare::activity(name);
    /// }
    /// ```
    pub fn current() -> Self {
        Scope::current().interrupt()
    }

    /// The same, which is waited for in `host`.
    pub(crate) fn in_host(self, host: Option<Arc<dyn Host>>) -> Self {
        Self { host, ..self }
    }

    /// This one, which `around` sets as well. Setting it leaves `around` alone.
    fn within(&self, around: &Self) -> Self {
        let mut states = self.around.to_vec();

        for state in around.states() {
            if !self.states().any(|own| Arc::ptr_eq(own, state)) {
                states.push(state.clone());
            }
        }

        Self {
            own: self.own.clone(),
            around: states.into(),
            host: self.host.clone(),
        }
    }

    fn states(&self) -> impl Iterator<Item = &Arc<State>> {
        iter::once(&self.own).chain(self.around.iter())
    }

    fn registered(&self) -> Vec<Registered<'_>> {
        let states = self.states();
        states.map(|state| Registered { state, id: None }).collect()
    }

    /// Set this, for good.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Interrupt;
    ///
    /// let interrupt = Interrupt::new();
    /// interrupt.clone().set();
    /// assert!(interrupt.is_set());
    /// ```
    pub fn set(&self) {
        self.own.is_set.store(true, Ordering::Relaxed);

        // NB: A waker can run anything, so the lock must be gone by then.
        let wakers = std::mem::take(&mut self.own.waiting().wakers);
        wakers.into_values().for_each(Waker::wake);
    }

    /// Whether this was set.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Interrupt;
    ///
    /// fn wait_for(interrupt: &Interrupt, mut is_done: impl FnMut() -> bool) -> bool {
    ///     while !interrupt.is_set() {
    ///         if is_done() {
    ///             return true;
    ///         }
    ///     }
    ///
    ///     false
    /// }
    ///
    /// assert!(wait_for(&Interrupt::new(), || true));
    /// ```
    pub fn is_set(&self) -> bool {
        self.states()
            .any(|state| state.is_set.load(Ordering::Relaxed))
    }

    /// Block until this is set.
    ///
    /// # Examples
    ///
    /// A scheduler which waits for events can be told by one more of them:
    ///
    /// ```
    /// use std::sync::mpsc;
    /// use std::thread;
    ///
    /// use fanfare::Interrupt;
    ///
    /// enum Event {
    ///     Interrupted,
    /// }
    ///
    /// let interrupt = Interrupt::new();
    /// let (sender, events) = mpsc::channel();
    ///
    /// thread::spawn({
    ///     let interrupt = interrupt.clone();
    ///
    ///     move || {
    ///         interrupt.wait();
    ///         _ = sender.send(Event::Interrupted);
    ///     }
    /// });
    ///
    /// interrupt.set();
    /// assert!(matches!(events.recv(), Ok(Event::Interrupted)));
    /// ```
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub fn wait(&self) {
        let signal = Arc::new(Signal::default());
        let mut registered = self.registered();

        if register(&mut registered, &signal.clone().into()).is_pending() {
            let woken = signal
                .changed
                .wait_while(signal.is_woken(), |is_woken| !*is_woken);
            drop(woken);
        }
    }

    /// Block until this is set, but no longer than `timeout`. Returns whether it
    /// was set.
    ///
    /// Nothing can block in a browser, where this returns right away.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use fanfare::Scope;
    /// use fanfare::testing::Recorder;
    ///
    /// /// Look for something every now and then. Returns `None` if it was
    /// /// interrupted.
    /// fn poll<T>(scope: &Scope, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    ///     let interrupt = scope.interrupt();
    ///
    ///     loop {
    ///         if let Some(found) = look() {
    ///             return Some(found);
    ///         }
    ///
    ///         if interrupt.wait_timeout(Duration::from_millis(10)) {
    ///             return None;
    ///         }
    ///     }
    /// }
    ///
    /// let mut answers = [None, Some(42)].into_iter();
    /// assert_eq!(poll(&Recorder::new(), || answers.next()?), Some(42));
    /// ```
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        if let Some(host) = &self.host {
            if !self.is_set() {
                host.wait(timeout);
            }

            return self.is_set();
        }

        // NB: There is no clock in a browser, and asking for the time panics.
        if !cfg!(all(target_family = "wasm", target_os = "unknown")) {
            let signal = Arc::new(Signal::default());
            let mut registered = self.registered();

            if register(&mut registered, &signal.clone().into()).is_pending() {
                let woken =
                    signal
                        .changed
                        .wait_timeout_while(signal.is_woken(), timeout, |is_woken| !*is_woken);
                drop(woken);
            }
        }

        self.is_set()
    }

    /// Wait until this is set, with any async runtime.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::pin::pin;
    ///
    /// use fanfare::Scope;
    /// use futures_util::future::{Either, select};
    ///
    /// /// Returns `None` if it was interrupted.
    /// async fn unless_interrupted<T>(
    ///     scope: Scope,
    ///     work: impl Future<Output = T>,
    /// ) -> Option<T> {
    ///     let interrupt = scope.interrupt();
    ///
    ///     match select(pin!(work), pin!(interrupt.wait_async())).await {
    ///         Either::Left((output, _)) => Some(output),
    ///         Either::Right(..) => None,
    ///     }
    /// }
    /// ```
    pub async fn wait_async(&self) {
        let mut registered = self.registered();
        future::poll_fn(|cx| register(&mut registered, cx.waker())).await;
    }
}

/// Call `pressed` at each Ctrl-C, on a thread of its own, and end the program if
/// it gives an exit code.
///
/// Nothing is done where SIGINT is ignored, as in a background job of a script,
/// or where the application handles it already.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn on_ctrl_c(
    mut pressed: impl FnMut() -> Option<i32> + Send + 'static,
) -> Result<(), Error> {
    use because::Context;

    let handler = move || {
        if let Some(code) = pressed() {
            std::process::exit(code);
        }
    };

    match ctrlc::try_set_handler(handler) {
        Err(ctrlc::Error::MultipleHandlers) => Ok(()),
        result => result.context(Message::HandleCtrlC),
    }
}

#[cfg(test)]
mod tests {
    use std::future;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::pin;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::model::record::{Described, Record};
    use crate::model::{self, Change, Current, Sink};

    #[derive(Default)]
    struct TestSink(Mutex<Record>);

    impl Sink for TestSink {
        fn send(&self, change: Change) {
            self.0.lock().unwrap().apply(change, Duration::ZERO);
        }
    }

    fn describe(f: impl FnOnce()) -> Described {
        let sink = Arc::new(TestSink::default());

        {
            let _entered = Current::new(sink.clone(), None).enter();
            f();
        }

        let record = std::mem::take(&mut *sink.0.lock().unwrap());
        record.finish(Duration::ZERO)
    }

    fn items<const N: usize>(names: [&str; N]) -> [(&str, &str); N] {
        names.map(|name| (name, name))
    }

    fn parallel(at_once: usize) -> Parallel {
        Parallel::new("group").at_once(at_once)
    }

    /// Run with both threads and futures, which are to do the same.
    fn both(
        parallel: impl Fn() -> Parallel,
        names: &[&'static str],
        body: impl Fn(&str) -> io::Result<usize> + Sync,
        check: impl Fn(Vec<Outcome<usize, String>>, Described),
    ) {
        fn outcomes(outcomes: Outcomes<usize, io::Error>) -> Vec<Outcome<usize, String>> {
            let outcomes = outcomes.into_iter().map(|outcome| match outcome {
                Outcome::Ok(value) => Outcome::Ok(value),
                Outcome::Failed(error) => Outcome::Failed(error.to_string()),
                Outcome::Cancelled(error) => Outcome::Cancelled(error.to_string()),
                Outcome::NotStarted => Outcome::NotStarted,
            });

            outcomes.collect()
        }

        let items = || names.iter().map(|name| (name, *name));
        let mut result = Vec::new();

        let described =
            describe(|| result = outcomes(parallel().run(items(), |_, name| body(name))));
        check(result, described);

        let mut result = Vec::new();

        let described = describe(|| {
            let future = parallel().run_async(items(), async |_, name| {
                pause().await;
                body(name)
            });

            result = outcomes(block_on(future));
        });

        check(result, described);
    }

    fn block_on<F>(future: F) -> F::Output
    where
        F: Future,
    {
        let mut future = pin!(future);

        loop {
            if let Poll::Ready(output) = poll(future.as_mut()) {
                return output;
            }
        }
    }

    fn poll<F>(future: std::pin::Pin<&mut F>) -> Poll<F::Output>
    where
        F: Future,
    {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn waiting_for_an_interrupt() {
        struct Count(AtomicUsize);

        impl std::task::Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let interrupt = Interrupt::new();
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);

        let mut first = pin!(interrupt.wait_async());
        let mut second = Box::pin(interrupt.wait_async());
        let mut dropped = Box::pin(interrupt.wait_async());

        for _ in 0..2 {
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert!(second.as_mut().poll(&mut cx).is_pending());
            assert!(dropped.as_mut().poll(&mut cx).is_pending());
        }

        drop(dropped);
        assert_eq!(interrupt.own.waiting().wakers.len(), 2);

        thread::scope(|scope| {
            let waiting = scope.spawn(|| interrupt.wait());
            interrupt.set();
            waiting.join().unwrap();
        });

        assert_eq!(count.0.load(Ordering::Relaxed), 2);
        assert!(first.as_mut().poll(&mut cx).is_ready());
        assert!(second.as_mut().poll(&mut cx).is_ready());
        assert!(poll(pin!(interrupt.wait_async())).is_ready());
        interrupt.wait();
    }

    /// Is pending the first time it is polled.
    async fn pause() {
        let mut paused = false;

        future::poll_fn(move |cx| {
            if std::mem::replace(&mut paused, true) {
                return Poll::Ready(());
            }

            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await
    }

    fn ended(described: &Described) -> Vec<(&str, &model::Outcome)> {
        let nodes = described.nodes.iter();
        nodes.map(|n| (n.node.name(), &n.outcome)).collect()
    }

    fn not_started(described: &Described) -> Option<u64> {
        described.groups[0].group.waiting()
    }

    #[test]
    fn outcomes_are_in_order() {
        let check = |outcomes: Vec<_>, described: Described| {
            assert_eq!(outcomes, [3, 1, 2].map(Outcome::Ok));
            assert_eq!(described.groups.len(), 1);
            assert_eq!(described.groups[0].group.name, "group");
            assert_eq!(described.groups[0].group.total, Some(3));
            assert_eq!(described.groups[0].group.tasks.ok, 3);
        };

        let names = ["ccc", "a", "bb"];
        both(|| parallel(2), &names, |name| Ok(name.len()), check);
    }

    #[test]
    fn nothing_to_do() {
        let check = |outcomes: Vec<_>, described: Described| {
            assert_eq!(outcomes, []);
            assert_eq!(described.groups[0].group.total, Some(0));
        };

        both(|| parallel(2), &[], |_| Ok(0), check);
    }

    #[test]
    fn goes_on_after_a_failure() {
        let body = |name: &str| match name {
            "b" => Err(io::Error::other("no")),
            _ => Ok(1),
        };

        let check = |outcomes: Vec<_>, described: Described| {
            let failed = Outcome::Failed(String::from("no"));
            assert_eq!(outcomes, [Outcome::Ok(1), failed, Outcome::Ok(1)]);

            let model::Outcome::Failed(Some(failure)) = &described.nodes[1].outcome else {
                panic!("{described:?}");
            };

            assert_eq!(failure.message, "no");
            assert_eq!(not_started(&described), Some(0));
        };

        both(|| parallel(1), &["a", "b", "c"], body, check);
    }

    #[test]
    fn skipped_tasks_return_as_usual() {
        let body = |name: &str| {
            if name == "b" {
                crate::skip_task("not needed");
            }

            Ok(1)
        };

        let check = |outcomes: Vec<_>, described: Described| {
            assert_eq!(outcomes, [Outcome::Ok(1), Outcome::Ok(1)]);

            let skipped = model::Outcome::Skipped {
                reason: String::from("not needed"),
            };

            let expected = [("a", &model::Outcome::Ok), ("b", &skipped)];
            assert_eq!(ended(&described), expected);
            assert_eq!(described.groups[0].group.tasks.skipped, 1);
        };

        both(|| parallel(1), &["a", "b"], body, check);
    }

    #[test]
    fn stops_on_failure() {
        let check = |outcomes: Vec<_>, described: Described| {
            let failed = Outcome::Failed(String::from("no"));
            assert_eq!(outcomes, [failed, Outcome::NotStarted, Outcome::NotStarted]);
            assert_eq!(described.nodes.len(), 1);
            assert_eq!(not_started(&described), Some(2));
        };

        let parallel = || parallel(1).stop_on_failure();
        let body = |_: &str| Err(io::Error::other("no"));
        both(parallel, &["a", "b", "c"], body, check);
    }

    #[test]
    fn interrupted() {
        for fails in [false, true] {
            let interrupt = Mutex::new(Interrupt::new());

            let parallel = || {
                let mut interrupt = interrupt.lock().unwrap();
                *interrupt = Interrupt::new();
                parallel(1).interrupt(&interrupt)
            };

            let body = |_: &str| {
                interrupt.lock().unwrap().set();

                if fails {
                    return Err(io::Error::other("signal: 2"));
                }

                Ok(1)
            };

            let check = |outcomes: Vec<_>, described: Described| {
                let (outcome, told) = if fails {
                    let outcome = Outcome::Cancelled(String::from("signal: 2"));
                    (outcome, model::Outcome::Cancelled)
                } else {
                    (Outcome::Ok(1), model::Outcome::Ok)
                };

                assert_eq!(outcomes, [outcome, Outcome::NotStarted]);
                assert_eq!(ended(&described), [("a", &told)]);
                assert_eq!(not_started(&described), Some(1));
            };

            both(parallel, &["a", "b"], body, check);
        }
    }

    /// The steps of a task stop once `set` was called in them, on any thread.
    fn steps_are_stopped(interrupt: &Interrupt, set: impl Fn() + Sync) {
        let mut outcomes = Vec::new();

        let described = describe(|| {
            let group = parallel(1).interrupt(interrupt);

            let ended = group.run(items(["a", "b"]), |_, _| {
                crate::step("step", || {
                    assert!(!Interrupt::current().is_set());
                    set();

                    let inherited = crate::inherit(|| {
                        assert!(Interrupt::current().is_set());
                        crate::step("inherited", || Err::<(), _>(io::Error::other("stopped")))
                    });

                    thread::scope(|scope| scope.spawn(inherited).join().unwrap())
                })
            });

            outcomes = ended.into_iter().collect();
            assert!(!Interrupt::current().is_set());
        });

        check_stopped(&outcomes, &described);
    }

    fn check_stopped(outcomes: &[Outcome<(), io::Error>], described: &Described) {
        assert!(
            matches!(outcomes, [Outcome::Cancelled(..), Outcome::NotStarted]),
            "{outcomes:?}"
        );

        let cancelled = &model::Outcome::Cancelled;
        let expected = ["a", "step", "inherited"].map(|name| (name, cancelled));
        assert_eq!(ended(described), expected);
    }

    #[test]
    fn steps_are_cancelled_by_the_interrupt_of_the_group() {
        let interrupt = Interrupt::new();
        steps_are_stopped(&interrupt, || interrupt.set());
    }

    #[test]
    fn steps_set_the_interrupt_of_the_group() {
        let interrupt = Interrupt::new();
        steps_are_stopped(&interrupt, || Interrupt::current().set());
        assert!(interrupt.is_set());
    }

    #[test]
    fn futures_carry_the_interrupt_of_the_group() {
        let interrupt = &Interrupt::new();
        let mut outcomes = Vec::new();

        let described = describe(|| {
            let group = parallel(1).interrupt(interrupt);

            // It isn't only there once the future is polled.
            let future = group.run_async(items(["a", "b"]), |_, _| {
                let current = Interrupt::current();

                crate::step_async("step", async move {
                    pause().await;
                    interrupt.set();
                    current.wait_async().await;

                    let inherited = crate::inherit_async(async {
                        pause().await;
                        assert!(Interrupt::current().is_set());
                        crate::step("inherited", || Err::<(), _>(io::Error::other("stopped")))
                    });

                    thread::scope(|s| s.spawn(|| block_on(inherited)).join().unwrap())
                })
            });

            outcomes = block_on(future).into_iter().collect();
            assert!(!Interrupt::current().is_set());
        });

        check_stopped(&outcomes, &described);
    }

    #[test]
    fn groups_use_the_interrupt_around_them() {
        for own in [false, true] {
            let (around, inner) = (Interrupt::new(), Interrupt::new());

            let outcomes = parallel(1).interrupt(&around).run([("a", ())], |_, ()| {
                let mut group = parallel(1);

                if own {
                    group = group.interrupt(&inner);
                }

                let outcomes = group.run(items(["b", "c"]), |_, _| {
                    around.set();
                    crate::step("step", || Err::<(), _>(io::Error::other("stopped")))
                });

                outcomes.into_result().map(drop)
            });

            let outcomes = outcomes.into_iter().collect::<Vec<_>>();
            assert!(matches!(outcomes[..], [Outcome::Cancelled(..)]));
            assert!(!inner.is_set());
        }
    }

    #[test]
    fn an_interrupt_stays_in_its_group() {
        let (around, inner) = (Interrupt::new(), Interrupt::new());

        let outcomes = parallel(1)
            .interrupt(&around)
            .run(items(["a", "b"]), |_, _| {
                let group = parallel(1).interrupt(&inner);

                _ = group.run([("c", ())], |_, ()| {
                    Interrupt::current().set();
                    io::Result::Ok(())
                });

                assert!(!Interrupt::current().is_set());
                Err::<(), _>(io::Error::other("no"))
            });

        let outcomes = outcomes.into_iter().collect::<Vec<_>>();
        assert!(matches!(
            outcomes[..],
            [Outcome::Failed(..), Outcome::Failed(..)]
        ));
        assert!(inner.is_set());
        assert!(!around.is_set());
    }

    #[test]
    fn waiting_for_the_interrupt_around() {
        for sets_own in [false, true] {
            let (own, around) = (Interrupt::new(), Interrupt::new());
            let both = own.within(&around).within(&around);
            assert_eq!(both.states().count(), 2);

            let mut future = pin!(both.wait_async());
            assert!(poll(future.as_mut()).is_pending());
            assert!(!both.wait_timeout(Duration::from_millis(1)));

            thread::scope(|scope| {
                let waiting = [
                    scope.spawn(|| both.wait()),
                    scope.spawn(|| assert!(both.wait_timeout(Duration::MAX))),
                ];

                if sets_own { &own } else { &around }.set();

                for thread in waiting {
                    thread.join().unwrap();
                }
            });

            assert!(poll(future).is_ready());
            assert_eq!((own.is_set(), around.is_set()), (sets_own, !sets_own));
            assert!(own.own.waiting().wakers.is_empty());
            assert!(around.own.waiting().wakers.is_empty());
        }
    }

    #[test]
    fn what_runs_is_left_to_end() {
        let interrupt = Interrupt::new();

        let described = describe(|| {
            let parallel = parallel(2).interrupt(&interrupt);

            let future = parallel.run_async(items(["a", "b", "c"]), async |_, name| {
                if name == "a" {
                    interrupt.set();
                } else {
                    pause().await;
                }

                io::Result::Ok(name)
            });

            let outcomes = block_on(future).into_iter().collect::<Vec<_>>();
            let [Outcome::Ok("a"), Outcome::Ok("b"), Outcome::NotStarted] = outcomes[..] else {
                panic!("{outcomes:?}");
            };
        });

        assert_eq!(not_started(&described), Some(1));
    }

    #[test]
    fn threads_at_once() {
        let barrier = Barrier::new(3);
        let running = AtomicUsize::new(0);

        let outcomes = parallel(3).run((0..9).map(|n| (n, n)), |_, _| {
            let others = running.fetch_add(1, Ordering::SeqCst);
            barrier.wait();
            running.fetch_sub(1, Ordering::SeqCst);
            barrier.wait();
            io::Result::Ok(others < 3)
        });

        assert_eq!(outcomes.into_result().unwrap(), [true; 9]);
    }

    #[test]
    fn futures_at_once() {
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);

        let future = parallel(3).run_async((0..9).map(|n| (n, n)), async |_, _| {
            let others = running.fetch_add(1, Ordering::SeqCst);
            most.fetch_max(others + 1, Ordering::SeqCst);
            pause().await;
            running.fetch_sub(1, Ordering::SeqCst);
            io::Result::Ok(())
        });

        assert_eq!(block_on(future).into_result().unwrap().len(), 9);
        assert_eq!(most.into_inner(), 3);
    }

    #[test]
    fn at_least_one_at_once() {
        both(
            || parallel(0),
            &["a"],
            |_| Ok(1),
            |outcomes, _| assert_eq!(outcomes, [Outcome::Ok(1)]),
        );
    }

    #[test]
    fn feedback_is_about_the_task() {
        let body = |name: &str| {
            crate::result(name);
            crate::step("step", || io::Result::Ok(1))
        };

        let check = |_: Vec<_>, described: Described| {
            for task in ["a", "b"] {
                let nodes = described.nodes.iter().filter(|n| n.node.task == task);
                let results = nodes.map(|n| n.node.result.as_deref());
                assert_eq!(results.collect::<Vec<_>>(), [Some(task), None]);
            }
        };

        both(|| parallel(2), &["a", "b"], body, check);
    }

    #[test]
    fn panics_are_passed_on() {
        // With one at once it is this thread, and else it can be another.
        for at_once in [1, 2] {
            let barrier = Barrier::new(at_once);

            let described = describe(|| {
                let names = items(["a", "b", "c", "d"]);

                let panic = catch_unwind(AssertUnwindSafe(|| {
                    parallel(at_once).run(names, |_, name| {
                        // Both threads are busy, so any of them can get `a`.
                        if at_once == 1 || name == "a" || name == "b" {
                            barrier.wait();
                        }

                        if name == "a" {
                            panic!("on purpose");
                        }

                        io::Result::Ok(())
                    })
                }));

                let panic = panic.unwrap_err();
                assert_eq!(panic.downcast_ref::<&str>(), Some(&"on purpose"));
            });

            assert_eq!(ended(&described)[0], ("a", &model::Outcome::Cancelled));
            let others = ended(&described).split_off(1);
            assert!(others.iter().all(|(_, o)| **o == model::Outcome::Ok));
            assert_eq!(others.is_empty(), at_once == 1);
        }
    }

    #[test]
    fn panics_of_futures_are_passed_on() {
        let described = describe(|| {
            let panic = catch_unwind(AssertUnwindSafe(|| {
                block_on(
                    parallel(2).run_async(items(["a", "b", "c"]), async |_, name| {
                        if name == "b" {
                            panic!("on purpose");
                        }

                        future::pending::<io::Result<()>>().await
                    }),
                )
            }));

            assert!(panic.is_err());
            assert!(Current::get().unwrap().node().is_none());
        });

        let cancelled = &model::Outcome::Cancelled;
        assert_eq!(ended(&described), [("a", cancelled), ("b", cancelled)]);
    }

    #[test]
    fn dropping_the_future_cancels() {
        let described = describe(|| {
            let future = parallel(2).run_async(items(["a", "b", "c"]), async |_, _| {
                future::pending::<io::Result<()>>().await
            });

            assert!(poll(pin!(future)).is_pending());
        });

        let cancelled = &model::Outcome::Cancelled;
        assert_eq!(ended(&described), [("a", cancelled), ("b", cancelled)]);
        assert_eq!(not_started(&described), Some(1));
    }

    #[test]
    fn futures_can_be_spawned() {
        fn check(_: impl Send + 'static) {}

        check(parallel(1).run_async([("a", 1)], async |_, n| {
            pause().await;
            anyhow::Ok(n)
        }));

        let names = vec![String::from("a")];
        let items = names.into_iter().map(|name| (name.clone(), name));

        check(parallel(1).run_async(items, |_, name| async move {
            pause().await;
            io::Result::Ok(name)
        }));
    }

    #[test]
    fn the_error_says_which_failed() {
        fn message<const N: usize>(outcomes: [Outcome<(), ()>; N]) -> Option<String> {
            let names = ["a", "b", "c", "d"].map(String::from);

            let outcomes = Outcomes {
                names: names.into_iter().take(N).collect(),
                outcomes: outcomes.into(),
            };

            Some(outcomes.into_result().err()?.to_string())
        }

        use Outcome::{Cancelled, Failed, NotStarted, Ok};

        let check = |message: Option<String>, expected| assert_eq!(message.as_deref(), expected);
        check(message([]), None);
        check(message([Ok(())]), None);
        check(message([Ok(()), Failed(())]), Some("`b` failed"));
        check(
            message([Failed(()), Failed(()), NotStarted, Failed(())]),
            Some("`a`, `b` and `d` failed"),
        );
        check(message([Ok(()), Cancelled(())]), Some("Interrupted"));
        check(message([Ok(()), NotStarted]), Some("Interrupted"));
    }

    /// A runtime with several threads takes nothing else, and what is borrowed is
    /// where that is easily lost.
    #[test]
    fn futures_which_borrow_can_be_spawned() {
        fn spawn<F: Future + Send + 'static>(_: F) {}

        async fn fetch(client: &str, url: &str) -> io::Result<usize> {
            future::ready(client.len() + url.len()).await;
            Ok(url.len())
        }

        spawn(async {
            let client = String::from("client");
            let urls = [String::from("url")];
            let (client, items) = (&client, urls.iter().map(|url| (url, url)));

            parallel(2)
                .run_async(items, |_, url| async move { fetch(client, url).await })
                .await
                .into_result()
        });
    }

    #[test]
    fn waiting_for_a_limited_time() {
        let interrupt = Interrupt::new();
        assert!(!interrupt.wait_timeout(Duration::ZERO));
        assert!(!interrupt.wait_timeout(Duration::from_millis(1)));

        thread::scope(|scope| {
            let waiting = scope.spawn(|| interrupt.wait_timeout(Duration::MAX));

            interrupt.set();
            assert!(waiting.join().unwrap());
        });

        assert!(interrupt.wait_timeout(Duration::ZERO));
        assert!(interrupt.wait_timeout(Duration::MAX));
    }

    /// Counts what it is told, and has no time which passes.
    #[derive(Default)]
    struct TestHost {
        waited: AtomicUsize,
        spawned: AtomicUsize,
        entered: AtomicUsize,
        exited: AtomicUsize,
        joined: AtomicUsize,
    }

    impl TestHost {
        fn counts(&self) -> [usize; 5] {
            let counts = [
                &self.waited,
                &self.spawned,
                &self.entered,
                &self.exited,
                &self.joined,
            ];

            counts.map(|count| count.load(Ordering::SeqCst))
        }
    }

    impl Host for TestHost {
        fn size(&self) -> Option<(u16, u16)> {
            None
        }

        fn now(&self) -> Duration {
            Duration::ZERO
        }

        fn write(&self, _: &[u8]) {}

        fn start(&self, _: bool, _: Box<dyn Fn() + Send + Sync>) {}

        fn wait(&self, _: Duration) {
            self.waited.fetch_add(1, Ordering::SeqCst);
        }

        fn spawn(&self) -> u64 {
            self.spawned.fetch_add(1, Ordering::SeqCst) as u64
        }

        fn enter(&self, _: u64) {
            self.entered.fetch_add(1, Ordering::SeqCst);
        }

        fn exit(&self, _: u64) {
            self.exited.fetch_add(1, Ordering::SeqCst);
        }

        fn join(&self) {
            self.joined.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Default)]
    struct HostedSink {
        record: TestSink,
        interrupt: Interrupt,
        host: Option<Arc<dyn Host>>,
    }

    impl Sink for HostedSink {
        fn send(&self, change: Change) {
            self.record.send(change);
        }

        fn interrupt(&self) -> Option<&Interrupt> {
            Some(&self.interrupt)
        }

        fn host(&self) -> Option<&Arc<dyn Host>> {
            self.host.as_ref()
        }
    }

    /// Like [`describe`], where nothing is entered and all there is is the scope.
    fn describe_scope(f: impl FnOnce(&Scope)) -> Described {
        let sink = Arc::new(TestSink::default());
        f(&Scope(Some(Current::new(sink.clone(), None))));
        let record = std::mem::take(&mut *sink.0.lock().unwrap());
        record.finish(Duration::ZERO)
    }

    #[test]
    fn belongs_to_its_scope_wherever_it_is_run() {
        let described = describe_scope(|scope| {
            let step = scope.step("outer");
            let threads = step.parallel("threads").at_once(2);
            let futures = step.parallel("futures").at_once(2);

            // What is current where they run doesn't matter.
            let elsewhere = describe(|| {
                let outcomes = threads.run(items(["a", "b"]), |scope, name| {
                    scope.step("step").run(|scope| {
                        scope.result(name);
                        io::Result::Ok(())
                    })
                });

                outcomes.into_result().unwrap();

                let future = futures.run_async(items(["c", "d"]), async |scope: Scope, name| {
                    pause().await;
                    scope.result(name);
                    io::Result::Ok(())
                });

                block_on(future).into_result().unwrap();
            });

            assert!(elsewhere.nodes.is_empty());
            assert!(elsewhere.groups.is_empty());
            step.ok();
        });

        let groups = described.groups.iter().map(|g| g.group.name.as_str());
        assert_eq!(groups.collect::<Vec<_>>(), ["outer", "threads", "futures"]);

        for name in ["a", "b", "c", "d"] {
            let mut nodes = described.nodes.iter();
            let told = nodes.find(|n| n.node.result.as_deref() == Some(name));
            let node = &told.unwrap().node;
            assert_eq!(node.task, "outer");
            assert_eq!(node.path[0], name);
        }
    }

    #[test]
    fn the_scope_of_a_task_can_be_sent() {
        let described = describe_scope(|scope| {
            let future = scope
                .parallel("group")
                .run_async([("a", ())], |scope, ()| async move {
                    thread::spawn(move || scope.result("sent")).join().unwrap();
                    io::Result::Ok(())
                });

            block_on(future).into_result().unwrap();
        });

        assert_eq!(described.nodes[0].node.result.as_deref(), Some("sent"));
    }

    #[test]
    fn scopes_have_the_interrupt_of_their_group() {
        let sink = Arc::new(HostedSink::default());
        let scope = Scope(Some(Current::new(sink.clone(), None)));
        let own = Interrupt::new();

        let outcomes = scope.parallel("group").at_once(1).interrupt(&own).run(
            items(["a", "b"]),
            |scope, _| {
                scope.step("step").run(|scope| {
                    scope.interrupt().set();
                    assert!(scope.interrupt().is_set());
                    Err::<(), _>(io::Error::other("stopped"))
                })
            },
        );

        let outcomes = outcomes.into_iter().collect::<Vec<_>>();
        assert!(matches!(
            outcomes[..],
            [Outcome::Cancelled(..), Outcome::NotStarted]
        ));
        assert!(own.is_set());
        assert!(!scope.interrupt().is_set());

        // Without one of its own, it is that of the application.
        let outcomes = scope
            .parallel("group")
            .at_once(1)
            .run(items(["a", "b"]), |_, _| {
                sink.interrupt.set();
                io::Result::Ok(())
            });

        let outcomes = outcomes.into_iter().collect::<Vec<_>>();
        assert!(matches!(
            outcomes[..],
            [Outcome::Ok(()), Outcome::NotStarted]
        ));
        assert!(scope.interrupt().is_set());
    }

    #[test]
    fn the_host_comes_from_the_scope() {
        let host = Arc::new(TestHost::default());

        let sink = Arc::new(HostedSink {
            host: Some(host.clone()),
            ..HostedSink::default()
        });

        let scope = Scope(Some(Current::new(sink, None)));
        let interrupt = scope.interrupt();

        // It is carried along, so this can be anywhere.
        thread::spawn(move || assert!(!interrupt.wait_timeout(Duration::MAX)))
            .join()
            .unwrap();

        assert_eq!(host.counts(), [1, 0, 0, 0, 0]);

        // One which the application made is waited for in the host by a task.
        let own = Interrupt::new();

        let outcomes = scope.parallel("group").at_once(3).interrupt(&own).run(
            items(["a", "b", "c"]),
            |scope, _| {
                assert!(!scope.interrupt().wait_timeout(Duration::MAX));
                io::Result::Ok(())
            },
        );

        assert!(outcomes.into_result().is_ok());
        assert_eq!(host.counts(), [4, 2, 2, 2, 1]);

        // Itself it has none, also where one is current.
        scope.enter(|| assert!(!own.wait_timeout(Duration::from_millis(1))));
        assert_eq!(host.counts(), [4, 2, 2, 2, 1]);

        own.set();
        assert!(own.wait_timeout(Duration::MAX));
    }
}
