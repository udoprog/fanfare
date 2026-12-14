#![allow(clippy::arithmetic_side_effects)]

use std::fmt::Write as _;
use std::future;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::thread;

use tracing::{debug, info, warn};

use super::*;
use crate::terminal::tests::Buf;
use crate::{Diagnostic, Group, Interrupt, List, Parallel, Report, Table, Watch};

const COLUMNS: u16 = 60;

/// A process where nothing is real, and where time only passes when told to.
#[derive(Clone, Default)]
struct Fake {
    env: Vec<(&'static str, &'static str)>,
    is_terminal: bool,
    millis: Arc<AtomicU64>,
    /// Has what goes to stdout as well if it is a terminal.
    stderr: Buf,
    stdout: Buf,
}

impl Fake {
    fn piped() -> Self {
        Self::default()
    }

    fn terminal() -> Self {
        let buf = Buf::default();

        Self {
            is_terminal: true,
            stderr: buf.clone(),
            stdout: buf,
            ..Self::default()
        }
    }

    fn env(mut self, name: &'static str, value: &'static str) -> Self {
        self.env.push((name, value));
        self
    }

    fn outside(&self) -> Outside {
        let Self { env, millis, .. } = self.clone();

        let size = || {
            Some(Size {
                columns: COLUMNS,
                rows: 24,
            })
        };

        Outside {
            terminals: Terminals {
                stdout: self.is_terminal,
                stderr: self.is_terminal,
            },
            env: Box::new(move |name| {
                let (_, value) = env.iter().find(|(key, _)| *key == name)?;
                Some(OsString::from(value))
            }),
            clock: Box::new(move || Duration::from_millis(millis.load(Ordering::Relaxed))),
            stderr_size: Box::new(size),
            stdout_size: Box::new(size),
            stderr: Box::new(self.stderr.clone()),
            stdout: Box::new(self.stdout.clone()),
        }
    }

    fn pass(&self, millis: u64) {
        self.millis.fetch_add(millis, Ordering::Relaxed);
    }

    fn run<T, E, M>(&self, app: App, body: impl FnOnce(&Presenter) -> Result<T, E>) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        self.run_in(app, self.outside(), body)
    }

    fn run_in<T, E, M>(
        &self,
        app: App,
        outside: Outside,
        body: impl FnOnce(&Presenter) -> Result<T, E>,
    ) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let (run, filter) = Run::new(app, outside);
        let presenter = run.presenter.clone();
        let (dispatch, _) = filter.into_dispatch();
        tracing::dispatcher::with_default(&dispatch, || run.run(|| body(&presenter)))
    }

    #[track_caller]
    fn assert_shown(&self, expected: &str) {
        let shown = self.stderr.shown(usize::from(COLUMNS));
        assert_text(&shown, expected);
    }

    #[track_caller]
    fn assert_stdout(&self, expected: &str) {
        assert_text(&self.stdout.text(), expected);
    }
}

#[track_caller]
fn assert_text(actual: &str, expected: &str) {
    let expected = expected.strip_prefix('\n').unwrap_or(expected);

    assert!(
        actual == expected,
        "expected:\n{expected}\nactual:\n{actual}"
    );
}

fn app() -> App {
    App::new("ship")
}

fn ok() -> io::Result<()> {
    Ok(())
}

fn error(message: &str) -> io::Error {
    io::Error::other(message.to_owned())
}

/// What an application does, without anything about how it is shown.
fn deploy(fake: &Fake, presenter: &Presenter, look: impl Fn() + Sync) -> Result<(), Error> {
    info!(target: "ship::config", file = "ship.toml", "found settings");
    debug!(target: "ship::config", "not shown");
    info!(target: "registry", "not shown either");

    let mut table = Table::new().column("service").number("revision");
    table.row(["api", "118"]);
    table.print();

    Parallel::new("deploy")
        .at_once(1)
        .run([("api", 118), ("web", 42)], |revision| {
            crate::step("building", || {
                crate::progress(1, 3);
                fake.pass(1500);
                presenter.tick();
                look();
                warn!(target: "registry", "answered slowly");
                ok()
            })?;

            if revision == 42 {
                crate::hint("run `ship logs web`");
                return Err(error("no replicas"));
            }

            crate::result(format_args!("revision {revision}"));
            ok()
        })
        .into_result()?;

    Ok(())
}

#[test]
fn everything_piped() {
    let fake = Fake::piped();
    let code = fake.run(app(), |presenter| deploy(&fake, presenter, || ()));
    assert_eq!(code, ExitCode::FAILURE);

    fake.assert_shown(
        "
    info found settings  file=ship.toml
!   warn api registry: answered slowly
✓   1.5s api building
✓   1.5s api deploy 1/2 · revision 118
!   warn web registry: answered slowly
✓   1.5s web building
✗   1.5s web deploy 2/2 · no replicas
Hint: run `ship logs web`
✗  error web no replicas
Hint: run `ship logs web`
✗   3.0s ship deploy · 1 ok · 1 failed
",
    );

    fake.assert_stdout("SERVICE  REVISION\napi           118\n");
}

#[test]
fn everything_on_a_terminal() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let drawn = Mutex::new(Vec::new());

    let code = fake.run(app(), |presenter| {
        deploy(&fake, presenter, || {
            let shown = fake.stderr.shown(usize::from(COLUMNS));
            drawn.lock().unwrap().push(shown);
        })
    });

    assert_eq!(code, ExitCode::FAILURE);

    assert_text(
        &drawn.lock().unwrap()[1],
        "
    info found settings  file=ship.toml
!   warn api registry: answered slowly
✓   1.5s api deploy 1/2 · revision 118
▸   1.5s web building 1/3
⠋   3.0s ship deploy ━━━━━━━━━━────────── 1/2
",
    );

    fake.assert_shown(
        "
    info found settings  file=ship.toml
!   warn api registry: answered slowly
✓   1.5s api deploy 1/2 · revision 118
!   warn web registry: answered slowly
✗   1.5s web deploy 2/2 · no replicas
Hint: run `ship logs web`
✗  error web no replicas
Hint: run `ship logs web`
✗   3.0s ship deploy · 1 ok · 1 failed
SERVICE  REVISION
api           118
",
    );
}

#[test]
fn flags_and_environment() {
    let body = |_: &Presenter| {
        debug!(target: "ship_image", "from a crate of the application");
        warn!(target: "registry", "from somewhere else");
        crate::step("building", ok)
    };

    let app = || app().crates(["ship-image"]).accent(Accent::Magenta);
    let fake = Fake::piped();
    assert_eq!(fake.run(app(), body), ExitCode::SUCCESS);
    fake.assert_shown("!   warn registry: from somewhere else\n✓   0.0s ship building\n");

    let debug = Flags {
        debug: true,
        ..Flags::default()
    };

    let fake = Fake::piped();
    _ = fake.run(app().flags(debug), body);
    let shown = fake.stderr.text();
    assert!(shown.contains("debug ship_image: from a crate"), "{shown}");

    let fake = Fake::piped().env("RUST_LOG", "ship_image=debug,registry=off");
    _ = fake.run(app(), body);
    fake.assert_shown("   debug from a crate of the application\n✓   0.0s ship building\n");

    let fake = Fake::piped().env("SHIP_COLOR", "always");
    _ = fake.run(app(), body);
    let shown = fake.stderr.text();
    assert!(shown.contains("\x1b[1;35mship\x1b[0m"), "{shown:?}");
}

#[test]
fn a_result_ends_a_run_which_went_well() {
    let fake = Fake::terminal();

    let code = fake.run(app(), |_| {
        crate::step("listing", || {
            List::new(["api"]).print();
            crate::warning("one was left out");
            // Not before everything else is over.
            assert!(!fake.stderr.text().contains("api"));
            ok()
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);
    fake.assert_shown("!   warn one was left out\napi\n");
}

#[test]
fn errors_are_told_once() {
    let told = |body: &dyn Fn() -> Result<(), anyhow::Error>| {
        let fake = Fake::piped();

        let errors = Errors::new().on(|error: &io::Error, report: &mut Report| {
            report.hint("try again");

            if error.to_string().contains("seen") {
                report.already_shown();
            }
        });

        let code = fake.run(app().errors(errors), |_| body());
        assert_eq!(code, ExitCode::FAILURE);
        fake.stderr.text()
    };

    let failing =
        |message: &'static str| crate::step("building", move || Err::<(), _>(error(message)));

    let outside = told(&|| Err(anyhow::Error::from(error("no disk")).context("Starting")));
    assert_text(
        &outside,
        "✗  error Starting\n   cause no disk\nHint: try again\n",
    );

    let by_a_task = "✗   0.0s ship building · no disk\nHint: try again\n";
    assert_text(&told(&|| Ok(failing("no disk")?)), by_a_task);

    let with_context =
        told(&|| failing("no disk").map_err(|e| anyhow::Error::from(e).context("Starting")));
    assert_text(&with_context, &format!("{by_a_task}✗  error Starting\n"));

    // What the application says was shown only leaves hints, each once.
    let shown = told(&|| Err(error("seen already").into()));
    assert_text(&shown, "Hint: try again\n");

    let shown = told(&|| Ok(failing("seen already")?));
    assert_text(&shown, "✗   0.0s ship building · failed\nHint: try again\n");

    let found = told(&|| {
        crate::step("checking", || {
            Diagnostic::error("unknown key `tiemout`").emit();
            ok()
        })?;

        Err(error("seen already").into())
    });

    assert_text(
        &found,
        "
✗  error unknown key `tiemout`
✗   0.0s ship checking · 1 error
Hint: try again
",
    );
}

#[test]
fn failed_tasks_are_not_told_again() {
    let fake = Fake::piped();

    let code = fake.run(app(), |_| {
        let outcomes = Parallel::new("check").run([("api", ())], |()| Err::<(), _>(error("no")));

        outcomes
            .into_result()
            .map_err(|e| anyhow::Error::from(e).context("Checking"))
            .map(drop)
    });

    assert_eq!(code, ExitCode::FAILURE);
    fake.assert_shown("✗   0.0s ship check api · no\n");
}

#[test]
fn exit_codes() {
    let code = |body: &dyn Fn(&Presenter) -> io::Result<ExitCode>| {
        let errors = Errors::new().on(|error: &io::Error, report| {
            if error.kind() == io::ErrorKind::NotFound {
                report.exit_with(2);
            }
        });

        Fake::piped().run(app().errors(errors), body)
    };

    let not_found = || Err(io::Error::from(io::ErrorKind::NotFound));

    assert_eq!(code(&|_| Ok(ExitCode::SUCCESS)), ExitCode::SUCCESS);
    assert_eq!(code(&|_| Ok(ExitCode::from(7))), ExitCode::from(7));
    assert_eq!(code(&|_| Err(error("no"))), ExitCode::FAILURE);
    assert_eq!(code(&|_| not_found()), ExitCode::from(2));

    // What went wrong after an interrupt most likely did because of it, while
    // it is up to the application whether it ended well.
    let interrupt = |presenter: &Presenter| presenter.interrupt().set();

    let interrupted = code(&|presenter| {
        interrupt(presenter);
        not_found()
    });

    assert_eq!(interrupted, ExitCode::from(130));

    let interrupted = code(&|presenter| {
        interrupt(presenter);
        Ok(ExitCode::SUCCESS)
    });

    assert_eq!(interrupted, ExitCode::SUCCESS);
}

#[test]
fn interrupted() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let drawn = Mutex::new(String::new());

    let code = fake.run(app(), |presenter| {
        List::new(["printed before"]).print();

        Parallel::new("deploy")
            .at_once(1)
            .run([("api", ()), ("web", ())], |()| {
                crate::step("building", || {
                    Interrupt::current().set();
                    fake.pass(1000);
                    presenter.tick();
                    *drawn.lock().unwrap() = fake.stderr.shown(usize::from(COLUMNS));
                    ok()
                })?;

                Err::<(), _>(error("killed"))
            })
            .into_result()
            .map(drop)
    });

    assert_eq!(code, ExitCode::from(130));
    let drawn = drawn.into_inner().unwrap();
    assert!(drawn.contains("stopping"), "{drawn}");

    fake.assert_shown(
        "
■   1.0s api deploy · cancelled
■   1.0s ship deploy · 1 cancelled · 1 not started
printed before
",
    );
}

/// Two steps which are stopped by an error, as in work which can't be dropped.
fn stopped() -> Result<(), anyhow::Error> {
    crate::step("deploy web", || {
        crate::step("building", || {
            crate::step("compiling", || {
                Interrupt::current().set();
                Err::<(), _>(error("interrupted"))
            })
        })
        .map_err(|e| anyhow::Error::from(e).context("cannot build"))
    })
}

#[test]
fn errors_after_an_interrupt_cancel() {
    for fake in [Fake::piped(), Fake::terminal().env("NO_COLOR", "1")] {
        let code = fake.run(app(), |_| stopped().map_err(|e| e.context("Deploying")));
        assert_eq!(code, ExitCode::from(130));
        fake.assert_shown("■   0.0s ship deploy web · cancelled in building › compiling\n");
    }

    let verbose = Flags {
        verbose: true,
        ..Flags::default()
    };

    let fake = Fake::piped();
    let code = fake.run(app().flags(verbose), |_| stopped());
    assert_eq!(code, ExitCode::from(130));

    fake.assert_shown(
        "
■   0.0s ship deploy web · cancelled in building › compiling
   cause cannot build
   cause interrupted
",
    );

    // Nothing else says what went wrong here.
    let fake = Fake::piped();

    let code = fake.run(app(), |presenter| {
        presenter.interrupt().set();
        Err::<(), _>(error("no disk"))
    });

    assert_eq!(code, ExitCode::from(130));
    fake.assert_shown("✗  error no disk\n");
}

#[test]
fn what_failed_before_an_interrupt_stays_failed() {
    let fake = Fake::piped();

    let code = fake.run(app(), |presenter| {
        crate::step("deploy web", || {
            let built = crate::step("building", || Err::<(), _>(error("no disk")));
            presenter.interrupt().set();
            built
        })
    });

    assert_eq!(code, ExitCode::from(130));
    fake.assert_shown("✗   0.0s building · no disk\n✗   0.0s ship deploy web · failed\n");
}

#[test]
fn a_watch_ends_well_with_an_error_after_an_interrupt() {
    for is_verbose in [false, true] {
        let fake = Fake::piped();

        let flags = Flags {
            verbose: is_verbose,
            ..Flags::default()
        };

        let code = fake.run(app().flags(flags), |presenter| {
            Watch::start("serve").run(|watch| {
                watch.build("build").run(|| {
                    presenter.interrupt().set();
                    Err::<(), _>(error("interrupted"))
                })
            })
        });

        assert_eq!(code, ExitCode::from(130));
        let cause = if is_verbose {
            "   cause interrupted\n"
        } else {
            ""
        };

        fake.assert_shown(&format!(
            "■   0.0s build · cancelled\n{cause}✓   0.0s ship serve · 1 build · 1 cancelled\n"
        ));
    }
}

#[test]
fn interrupted_once_everything_was_started() {
    let fake = Fake::piped();

    let code = fake.run(app(), |presenter| {
        Parallel::new("deploy")
            .at_once(1)
            .run([("api", false), ("web", true)], |is_last| {
                if is_last {
                    presenter.interrupt().set();
                }

                ok()
            })
            .into_result()
            .map(drop)
    });

    assert_eq!(code, ExitCode::SUCCESS);
    let shown = fake.stderr.text();
    assert!(shown.ends_with("✓   0.0s ship deploy · 2 ok\n"), "{shown}");
}

#[test]
fn interrupting_is_how_a_watch_ends() {
    let fake = Fake::piped();

    let code = fake.run(app(), |presenter| {
        Watch::start("serve").run(|watch| {
            watch.build("build").run(ok)?;
            watch.serving("http://127.0.0.1:8080");
            presenter.interrupt().set();
            fake.pass(2000);
            ok()
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);
    let ended_well = fake.stderr.text();
    assert!(
        ended_well.ends_with("✓   2.0s ship serve · 1 build\n"),
        "{ended_well}"
    );

    // Nor does it matter if it is left running.
    let fake = Fake::piped();
    let mut left = None;

    let code = fake.run(app(), |presenter| {
        let watch = Watch::start("serve");
        watch.build("build").ok();
        watch.serving("http://127.0.0.1:8080");
        left = Some(watch);
        presenter.interrupt().set();
        fake.pass(2000);
        ok()
    });

    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(fake.stderr.text(), ended_well);
}

/// Catches what a hook for panics would show, with the hook of the process left
/// alone.
fn panics(fake: &Fake, presenter: &Presenter) {
    let mut stderr = fake.stderr.clone();
    presenter.aside(|| io::Write::write_all(&mut stderr, b"panicked: boom\n").unwrap());
    std::panic::resume_unwind(Box::new("boom"));
}

#[test]
fn panicking() {
    let expected = "
panicked: boom
■   1.0s ship building · cancelled
printed before
";

    let fake = Fake::terminal().env("NO_COLOR", "1");

    let code = fake.run(app(), |presenter| {
        crate::step("building", || {
            List::new(["printed before"]).print();
            fake.pass(1000);
            presenter.tick();
            panics(&fake, presenter);
            ok()
        })
    });

    assert_eq!(code, ExitCode::from(101));
    fake.assert_shown(expected);

    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (run, _) = Run::new(app(), fake.outside());
    let presenter = run.presenter.clone();

    let body = crate::step_async("building", async {
        List::new(["printed before"]).print();
        pause().await;
        fake.pass(1000);
        presenter.tick();
        panics(&fake, &presenter);
        ok()
    });

    let mut future = pin!(run.run_async(body));
    assert!(poll(future.as_mut()).is_pending());
    assert_eq!(poll(future), Poll::Ready(ExitCode::from(101)));
    fake.assert_shown(expected);
}

fn poll<F>(future: std::pin::Pin<&mut F>) -> Poll<F::Output>
where
    F: Future,
{
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// Is pending the first time it is polled.
async fn pause() {
    let mut paused = false;

    future::poll_fn(move |_| {
        if std::mem::replace(&mut paused, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[test]
fn dropping_a_future_ends_the_run() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (run, _) = Run::new(app(), fake.outside());

    let body = crate::step_async("building", async {
        pause().await;
        ok()
    });

    {
        let mut future = Box::pin(run.run_async(body));
        assert!(poll(future.as_mut()).is_pending());
        fake.assert_shown("⠋   0.0s ship building\n");
    }

    fake.assert_shown("■   0.0s ship building · cancelled\n");
}

#[test]
fn nothing_is_shown_once_it_is_over() {
    let fake = Fake::terminal();
    let mut left = None;

    let code = fake.run(app(), |_| {
        let group = Group::start("deploy", 2);
        left = Some((group.task("api"), group));
        ok()
    });

    assert_eq!(code, ExitCode::SUCCESS);
    let shown = fake.stderr.text();

    let (task, group) = left.unwrap();
    task.warning("too late");
    task.fail();
    group.task("web").ok();
    drop(group);
    assert_eq!(fake.stderr.text(), shown);
}

/// Logs something the first time it is called.
struct Logs(&'static str, AtomicBool);

impl Logs {
    fn new(message: &'static str) -> Self {
        Self(message, AtomicBool::new(false))
    }

    fn call(&self) {
        if !self.1.swap(true, Ordering::Relaxed) {
            info!(target: "ship", "{}", self.0);
        }
    }
}

struct LoggingWriter(Box<dyn io::Write + Send>, Logs);

impl io::Write for LoggingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // NB: Not while a log event is written, since those are dropped.
        if String::from_utf8_lossy(buf).contains("1/3") {
            self.1.call();
        }

        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn anything_passed_in_can_log() {
    let logged = |replace: &dyn Fn(Outside, Logs) -> Outside| {
        let fake = Fake::terminal().env("NO_COLOR", "1");
        let outside = replace(fake.outside(), Logs::new("from within"));

        let code = fake.run_in(app(), outside, |_| {
            crate::step("building", || {
                fake.pass(1000);
                crate::progress(1, 3);
                ok()
            })
        });

        assert_eq!(code, ExitCode::SUCCESS);
        fake.assert_shown("    info from within\n✓   1.0s ship building\n");
    };

    logged(&|outside, logs| Outside {
        clock: Box::new(move || {
            logs.call();
            (outside.clock)()
        }),
        ..outside
    });

    logged(&|outside, logs| Outside {
        stderr_size: Box::new(move || {
            logs.call();
            (outside.stderr_size)()
        }),
        ..outside
    });

    logged(&|outside, logs| Outside {
        stderr: Box::new(LoggingWriter(outside.stderr, logs)),
        ..outside
    });
}

#[test]
fn many_threads() {
    let fake = Fake::terminal().env("NO_COLOR", "1");

    let code = fake.run(app(), |presenter| {
        let names = (0..8).map(|n| (n.to_string(), n));

        thread::scope(|scope| {
            scope.spawn(|| (0..100).for_each(|_| presenter.tick()));

            let outcomes = Parallel::new("deploy").at_once(8).run(names, |n| {
                for done in 0..50 {
                    crate::progress(done, 50);
                    crate::warning(format_args!("{n}:{done}"));
                }

                ok()
            });

            outcomes.into_result().map(drop)
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);
    let shown = fake.stderr.shown(usize::from(COLUMNS));

    for n in 0..8 {
        let mut expected = String::new();

        for done in 0..50 {
            _ = writeln!(expected, "!   warn {n} {n}:{done}");
        }

        let prefix = format!("!   warn {n} ");
        let lines = shown.lines().filter(|line| line.starts_with(&prefix));
        let lines = lines.map(|line| format!("{line}\n")).collect::<String>();
        assert_eq!(lines, expected);
    }

    assert_eq!(shown.lines().count(), 8 * 50 + 8 + 1, "{shown}");
    assert!(shown.ends_with("✓   0.0s ship deploy · 8 ok\n"), "{shown}");
}

struct Full;

impl io::Write for Full {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(error("no space left"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn results_which_are_lost_are_told() {
    let fake = Fake::piped();

    let outside = Outside {
        stdout: Box::new(Full),
        ..fake.outside()
    };

    let code = fake.run_in(app(), outside, |_| {
        List::new(["api"]).print();
        ok()
    });

    assert_eq!(code, ExitCode::FAILURE);
    fake.assert_shown("✗  error Writing to stdout\n   cause no space left\n");
}
