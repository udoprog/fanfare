//! What was logged.

use std::fmt;
use std::sync::Arc;

use super::{Described, DescribedNode, Recorder};
use crate::log::LogLayer;
use crate::model::{Level, LogEvent};

impl Recorder {
    /// What records the events of a `tracing` subscriber it is put in, at every
    /// level which that lets through.
    ///
    /// An event is from the task or step whose [`Scope::span`] it happened in.
    ///
    /// The subscriber is usually only there for one thread, and a future is given
    /// one with [`with_subscriber`]. What is run by [`Parallel`] has it as well, and
    /// any other thread has to be given it.
    ///
    /// [`Parallel`]: crate::Parallel
    /// [`Scope::span`]: crate::Scope::span
    /// [`with_subscriber`]: tracing::instrument::WithSubscriber::with_subscriber
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::Scope;
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// fn update(scope: &Scope) {
    ///     let step = scope.step("updating");
    ///     step.span().in_scope(|| tracing::info!(files = 3, "updated"));
    ///     step.ok();
    /// }
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || update(&recorder));
    ///
    /// let described = recorder.end();
    /// assert_eq!(described.task("updating").logs()[0].message(), "updated");
    /// ```
    ///
    /// Events from the `log` crate are not seen by themselves, since it only has a
    /// logger for the whole process. Tests which need them can install one which
    /// passes them on to the subscriber of each thread. This still keeps them
    /// apart, and needs the `log04` feature:
    ///
    /// ```standalone_crate
    /// # #[cfg(feature = "log04")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use fanfare::testing::Recorder;
    /// use tracing_log::LogTracer;
    /// use tracing_subscriber::prelude::*;
    ///
    /// // Only once for all tests.
    /// LogTracer::init()?;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || log::info!("from the log crate"));
    /// assert_eq!(recorder.end().logs()[0].message(), "from the log crate");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "log04"))]
    /// # fn main() {}
    /// ```
    pub fn log_layer(&self) -> LogLayer {
        let layer = self.logs.get_or_init(|| {
            let layer = LogLayer::for_threads();

            layer.connect(Arc::downgrade(self.scope.sink()));
            layer
        });

        layer.clone()
    }
}

impl Described {
    /// Every log event, no matter where, in the order they were logged.
    ///
    /// See [`Recorder::log_layer`] for which ones are seen.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!("updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].message(), "updated");
    /// ```
    pub fn logs(&self) -> Vec<DescribedLog<'_>> {
        self.logs_where(|_| true)
    }

    fn logs_where(&self, f: impl Fn(Option<usize>) -> bool) -> Vec<DescribedLog<'_>> {
        let logs = self.logs.iter().filter(|log| f(log.node));
        logs.map(|log| DescribedLog { event: &log.event }).collect()
    }
}

impl<'a> DescribedNode<'a> {
    /// What was logged in it, in order.
    ///
    /// See [`Recorder::log_layer`] for which events are seen.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    ///
    /// tracing::subscriber::with_default(subscriber, || {
    ///     let step = recorder.step("updating");
    ///     step.span().in_scope(|| tracing::info!("updated"));
    ///     step.ok();
    /// });
    ///
    /// let described = recorder.end();
    /// assert_eq!(described.task("updating").logs()[0].message(), "updated");
    /// ```
    pub fn logs(&self) -> Vec<DescribedLog<'a>> {
        let index = Some(self.index);
        self.all.logs_where(|node| node == index)
    }
}

/// A log event, see [`Described::logs`].
///
/// # Examples
///
/// ```
/// use fanfare::testing::Recorder;
/// use tracing::Level;
/// use tracing_subscriber::prelude::*;
///
/// let recorder = Recorder::new();
/// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
///
/// tracing::subscriber::with_default(subscriber, || {
///     tracing::warn!(target: "app::index", crates = 3, "index is old");
/// });
///
/// let described = recorder.end();
/// let log = described.logs()[0];
/// assert_eq!(log.level(), Level::WARN);
/// assert_eq!(log.target(), "app::index");
/// assert_eq!(log.message(), "index is old");
/// assert_eq!(log.field("crates"), Some("3"));
/// ```
#[derive(Clone, Copy)]
pub struct DescribedLog<'a> {
    event: &'a LogEvent,
}

impl<'a> DescribedLog<'a> {
    /// How important it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing::Level;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::debug!("updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].level(), Level::DEBUG);
    /// ```
    pub fn level(&self) -> tracing_core::Level {
        match self.event.level {
            Level::Trace => tracing_core::Level::TRACE,
            Level::Debug => tracing_core::Level::DEBUG,
            Level::Info => tracing_core::Level::INFO,
            Level::Warn => tracing_core::Level::WARN,
            Level::Error => tracing_core::Level::ERROR,
        }
    }

    /// Where it comes from, which is the path of a module unless it says
    /// otherwise.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!(target: "app", "updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].target(), "app");
    /// ```
    pub fn target(&self) -> &'a str {
        &self.event.target
    }

    /// Its message, which is empty if it only has fields.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!("updated {}", "index"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].message(), "updated index");
    /// ```
    pub fn message(&self) -> &'a str {
        &self.event.message
    }

    /// The value of one of its fields, as text. Those of the spans it happened
    /// in are not included.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    /// tracing::subscriber::with_default(subscriber, || tracing::info!(files = 3, "updated"));
    /// let described = recorder.end();
    /// assert_eq!(described.logs()[0].field("files"), Some("3"));
    /// assert_eq!(described.logs()[0].field("crates"), None);
    /// ```
    pub fn field(&self, name: &str) -> Option<&'a str> {
        let field = self.event.fields.iter().find(|f| f.name == name)?;
        Some(&field.value)
    }

    /// The names of the spans it happened in, outermost first. Those from
    /// [`Scope::span`](crate::Scope::span) are not among them.
    ///
    /// # Examples
    ///
    /// ```
    /// use fanfare::testing::Recorder;
    /// use tracing_subscriber::prelude::*;
    ///
    /// let recorder = Recorder::new();
    /// let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
    ///
    /// tracing::subscriber::with_default(subscriber, || {
    ///     tracing::info_span!("request").in_scope(|| tracing::info!("sent"));
    /// });
    ///
    /// let described = recorder.end();
    ///
    /// assert_eq!(described.logs()[0].spans(), ["request"]);
    /// ```
    pub fn spans(&self) -> Vec<&'a str> {
        self.event.spans.iter().map(|s| s.name.as_str()).collect()
    }
}

impl fmt::Display for DescribedLog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.event, f)
    }
}

impl fmt::Debug for DescribedLog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::{Pin, pin};
    use std::sync::Barrier;
    use std::task::{Context, Poll, Waker};
    use std::thread;
    use std::{future, mem};

    use tracing::dispatcher::{self, Dispatch};
    use tracing::instrument::{Instrument, WithSubscriber};
    use tracing::subscriber::with_default;
    use tracing::{info, info_span};
    use tracing_subscriber::prelude::*;

    use super::super::tests::{panic_of, upgrade};
    use super::super::{Outcome, Scope};
    use super::*;
    use crate::Errors;

    /// As [`record`], along with what is logged.
    fn record_logs<T>(f: impl FnOnce(&Scope) -> T) -> (T, Described) {
        let recorder = Recorder::new();
        let subscriber = tracing_subscriber::registry().with(recorder.log_layer());
        with_default(subscriber, || recorder.record(f))
    }

    #[test]
    fn failure_shows_everything() {
        let (_, described) = record_logs(|scope| {
            upgrade(scope, |step| {
                step.span().in_scope(|| {
                    info_span!("request", id = 7).in_scope(|| info!(target: "app", n = 1, "hi"));
                });
            });
        });

        let panic = panic_of(|| {
            described.task("repos/a").step("cargo test");
        });

        let expected = "\
there is no step `cargo test` of task `repos/a` in what was described:

group upgrade (of 3)
  task repos/a: ok
    step cargo build: skipped, nothing changed
  task repos/b: cancelled
    step cargo build: failed
      error: exit code 1
      warning:
        old
        index
      hint: try again
      progress: 1 of 2 items
      output:
        \\u{1b}[31merror\\u{1b}[0m: no
        failed
      log: INFO app: hi n=1 in request id=7
outside of any task
  warning: no license file
    hint: add one
";

        assert_eq!(panic, expected);
    }

    #[test]
    fn tests_are_apart() {
        let barrier = Barrier::new(2);

        let run = |name: &'static str| {
            let (_, described) = record_logs(|scope| {
                let step = scope.step(name);
                barrier.wait();
                step.span().in_scope(|| info!("{name}"));
                barrier.wait();
                step.ok();
            });

            assert_eq!(described.tasks().len(), 1);
            assert_eq!(described.logs().len(), 1);
            assert_eq!(described.task(name).logs()[0].message(), name);
        };

        thread::scope(|threads| {
            threads.spawn(|| run("one"));
            threads.spawn(|| run("two"));
        });
    }

    #[test]
    fn events_are_from_the_span_they_are_in() {
        let (one, two) = (Recorder::new(), Recorder::new());

        let subscriber = tracing_subscriber::registry()
            .with(one.log_layer())
            .with(two.log_layer());

        // It is connected to what there is in the end.
        let one = one.errors(Errors::new());

        with_default(subscriber, || {
            let task = one.step("task");
            let step = task.step("step");
            let other = two.step("other");

            task.span().in_scope(|| {
                info!("in task");
                let _request = info_span!("request").entered();
                let _other = other.span().entered();
                info!("in other");
                let _step = step.span().entered();
                info!("in step");
                one.span().in_scope(|| info!("in neither"));
            });

            info!("without");
        });

        let messages = |logs: Vec<DescribedLog<'_>>| {
            logs.iter()
                .map(|log| (log.message().to_owned(), log.spans().concat()))
                .collect::<Vec<_>>()
        };

        let log = |message: &str, spans: &str| (message.to_owned(), spans.to_owned());

        let (one, two) = (one.end(), two.end());
        assert_eq!(one.logs().len(), 5);
        assert_eq!(two.logs().len(), 5);

        assert_eq!(
            messages(one.task("task").logs()),
            [log("in task", ""), log("in other", "request")]
        );

        let step = one.task("task").step("step");
        assert_eq!(messages(step.logs()), [log("in step", "request")]);

        assert_eq!(
            messages(two.task("other").logs()),
            [
                log("in other", "request"),
                log("in step", "request"),
                log("in neither", "request")
            ]
        );
    }

    #[test]
    fn one_thread_logs_for_many_tasks() {
        let recorder = Recorder::new();
        let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

        with_default(subscriber, || {
            let (a, b) = (recorder.step("a"), recorder.step("b"));
            a.span().in_scope(|| info!("from a"));
            b.span().in_scope(|| info!("from b"));

            let late = a.span();
            a.ok();
            late.in_scope(|| info!("too late"));
        });

        let layer = recorder.log_layer();
        let described = recorder.end();
        assert_eq!(described.task("a").logs()[0].message(), "from a");
        assert_eq!(described.task("b").logs()[0].message(), "from b");
        assert_eq!(described.logs().len(), 3);

        // There is nobody to tell any more.
        with_default(tracing_subscriber::registry().with(layer), || info!("lost"));
    }

    #[test]
    fn threads_take_part() {
        let (handle, described) = record_logs(|scope| {
            let step = scope.step("copying");

            thread::scope(|threads| {
                threads.spawn(|| {
                    step.warning("from a thread");
                    info!("not seen");
                });
            });

            // A thread is given the subscriber like any other code.
            let subscriber = dispatcher::get_default(Dispatch::clone);

            thread::scope(|threads| {
                threads.spawn(|| {
                    dispatcher::with_default(&subscriber, || {
                        step.span().in_scope(|| info!("from a closure"));
                    });
                });
            });

            let future = async { info!("from a future") }
                .instrument(step.span())
                .with_current_subscriber();

            thread::scope(|threads| {
                threads.spawn(|| {
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(pin!(future).poll(&mut cx).is_ready());
                    info!("not seen");
                });
            });

            step
        });

        // It outlives the recording.
        handle.warning("too late");
        handle.ok();

        let task = described.task("copying");
        assert_eq!(task.outcome(), Outcome::Cancelled);
        assert_eq!(task.warnings(), ["from a thread"]);

        let logs = described.logs();
        let logs = logs.iter().map(|log| log.message()).collect::<Vec<_>>();
        assert_eq!(logs, ["from a closure", "from a future"]);
        assert_eq!(task.logs().len(), 2);
    }

    #[test]
    fn parallel_tasks_log() {
        let names = ["a", "b", "c"];
        let barrier = Barrier::new(names.len());

        let (_, described) = record_logs(|scope| {
            scope.parallel("upgrade").at_once(names.len()).run(
                names.map(|name| (name, name)),
                |scope, name| {
                    let _logs = scope.span().entered();
                    // Each is on a thread of its own.
                    barrier.wait();
                    info!("{name}");
                    io::Result::Ok(())
                },
            )
        });

        for name in names {
            assert_eq!(described.task(name).logs()[0].message(), name);
        }
    }

    #[test]
    fn groups_in_steps_log() {
        let (_, described) = record_logs(|scope| {
            scope.step("building").run(|scope| {
                let images = scope.parallel("images").at_once(2);

                let pulled = images.run([("api", "api"), ("web", "web")], |scope, name| {
                    scope.step("pulling").run(|scope| {
                        scope.span().in_scope(|| info!("{name}"));
                        io::Result::Ok(())
                    })
                });

                pulled.into_result()
            })
        });

        let images = described.task("building").group("images");

        for name in ["api", "web"] {
            let pulling = images.task(name).step("pulling");
            assert_eq!(pulling.logs().len(), 1);
            assert_eq!(pulling.logs()[0].message(), name);
        }
    }

    #[test]
    fn futures_are_apart() {
        async fn run(name: &str) -> (io::Result<()>, Described) {
            let recorder = Recorder::new();
            let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

            let recording = recorder.record_async(async |scope| {
                scope
                    .step(name)
                    .run_async(async |scope| {
                        let mut paused = false;

                        future::poll_fn(|_| {
                            if mem::replace(&mut paused, true) {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;

                        scope.span().in_scope(|| info!("{name}"));
                        scope.result(name);
                        Ok(())
                    })
                    .await
            });

            recording.with_subscriber(subscriber).await
        }

        fn poll<F>(future: Pin<&mut F>) -> Poll<F::Output>
        where
            F: Future,
        {
            future.poll(&mut Context::from_waker(Waker::noop()))
        }

        let mut one = pin!(run("one"));
        let mut two = pin!(run("two"));
        assert!(poll(one.as_mut()).is_pending());
        assert!(poll(two.as_mut()).is_pending());

        for (future, name) in [(one, "one"), (two, "two")] {
            let Poll::Ready((result, described)) = poll(future) else {
                panic!("expected it to be done");
            };

            result.unwrap();
            assert_eq!(described.tasks().len(), 1);
            assert_eq!(described.task(name).result(), Some(name));
            assert_eq!(described.task(name).logs()[0].message(), name);
        }
    }
}
