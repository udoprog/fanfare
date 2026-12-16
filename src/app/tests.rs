#![allow(clippy::arithmetic_side_effects)]

#[cfg(feature = "tracing01")]
mod logs;

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::future;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::thread;

use futures_util::future::BoxFuture;

use super::*;
use crate::terminal::tests::Buf;
use crate::testing::Recorder;
use crate::{ColorChoice, Data, Diagnostic, Interrupt, List, Report, Scope, prompt};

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
    /// Whoever answers, if there is anybody.
    user: Option<Arc<User>>,
}

/// Types what they are told to, while looking at the screen.
#[derive(Default)]
struct User {
    acts: Mutex<VecDeque<Act>>,
    /// What was shown each time they were asked something.
    seen: Mutex<Vec<String>>,
    screen: Buf,
    restored: AtomicU64,
    /// Whether how the terminal is set up is remembered.
    is_held: AtomicBool,
}

enum Act {
    Type(&'static str),
    /// Something which happens while the question is there.
    Meanwhile(Box<dyn FnOnce() + Send>),
    /// Do nothing until the question goes away.
    Wait,
    /// Stop the program for a while.
    Stop,
    End,
}

impl User {
    fn act(&self, acts: impl IntoIterator<Item = Act>) {
        self.acts.lock().unwrap().extend(acts);
    }

    fn meanwhile(&self, f: impl FnOnce() + Send + 'static) {
        self.act([Act::Meanwhile(Box::new(f))]);
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn look(&self) {
        let shown = self.screen.shown(usize::from(COLUMNS));
        self.seen.lock().unwrap().push(shown);
    }
}

struct Typed(Arc<User>);

impl Keyboard for Typed {
    fn read_line(&self, is_secret: bool, is_over: &dyn Fn() -> bool) -> io::Result<prompt::Typed> {
        let Self(user) = self;
        user.look();

        loop {
            let act = user.acts.lock().unwrap().pop_front();

            return Ok(match act.expect("nothing more to do") {
                Act::Type(line) => {
                    if !is_secret {
                        let line = format!("{line}\n");
                        io::Write::write_all(&mut user.screen.clone(), line.as_bytes())?;
                    }

                    prompt::Typed::Line(line.to_owned())
                }
                Act::Meanwhile(f) => {
                    f();
                    continue;
                }
                Act::Wait => {
                    while !is_over() {
                        thread::yield_now();
                    }

                    prompt::Typed::Over
                }
                Act::Stop => prompt::Typed::Again,
                Act::End => prompt::Typed::End,
            });
        }
    }

    fn hold(&self) {
        self.0.is_held.store(true, Ordering::Relaxed);
    }

    fn restore(&self) {
        self.0.is_held.store(false, Ordering::Relaxed);
        self.0.restored.fetch_add(1, Ordering::Relaxed);
    }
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

    /// A terminal without colours, with somebody in front of it.
    fn attended() -> (Self, Arc<User>) {
        let mut fake = Self::terminal().env("NO_COLOR", "1");

        let user = Arc::new(User {
            screen: fake.stderr.clone(),
            ..User::default()
        });

        fake.user = Some(user.clone());
        (fake, user)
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
            keyboard: (self.user.clone()).map(|user| Box::new(Typed(user)) as Box<dyn Keyboard>),
            host: None,
        }
    }

    fn pass(&self, millis: u64) {
        self.millis.fetch_add(millis, Ordering::Relaxed);
    }

    fn run<T, E, M>(
        &self,
        app: AppBuilder,
        body: impl FnOnce(&Scope, &Presenter) -> Result<T, E>,
    ) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        self.run_in(app, self.outside(), body)
    }

    fn run_in<T, E, M>(
        &self,
        app: AppBuilder,
        outside: Outside,
        body: impl FnOnce(&Scope, &Presenter) -> Result<T, E>,
    ) -> ExitCode
    where
        T: Termination,
        E: AnyError<M>,
    {
        let (mut app, filter) = App::new(app, outside);
        let presenter = app.presenter.clone();
        app.logs = Logs::new(filter.unwrap(), Arc::downgrade(&presenter) as _);
        app.run(|scope| body(scope, &presenter))
    }

    #[track_caller]
    fn assert_shown(&self, expected: &str) {
        let shown = self.stderr.shown(usize::from(COLUMNS));
        assert_text(&shown, expected);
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

fn app() -> AppBuilder {
    App::builder("ship")
}

fn ok() -> io::Result<()> {
    Ok(())
}

fn error(message: &str) -> io::Error {
    io::Error::other(message.to_owned())
}

#[test]
fn a_result_ends_a_run_which_went_well() {
    let fake = Fake::terminal();

    let code = fake.run(app(), |scope, _| {
        scope.step("listing").run(|scope| {
            scope.print(List::new(["api"]));
            scope.warning("one was left out");
            // Not before the step is over.
            assert!(!fake.stderr.text().contains("api"));
            ok()
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);
    fake.assert_shown("!   warn one was left out\napi\n");
}

#[test]
fn task_names_are_padded_as_far_as_there_is_room_for() {
    let fake = Fake::terminal().env("NO_COLOR", "1");

    let code = fake.run(app(), |scope, _| {
        let group = scope.group("deploy", 2);
        let long = group.task("link /home/u/cfg/nvim/init.vim");
        let api = group.task("api");
        api.ok();
        long.ok();
        ok()
    });

    assert_eq!(code, ExitCode::SUCCESS);

    fake.assert_shown(
        "
✓   0.0s api                 deploy 1/2
✓   0.0s link /home/u/cfg/nvim/init.vim deploy 2/2
✓   0.0s ship deploy · 2 ok
",
    );
}

#[test]
fn errors_are_told_once() {
    let told = |body: &dyn Fn(&Scope) -> Result<(), anyhow::Error>| {
        let fake = Fake::piped();

        let errors = Errors::new().on(|error: &io::Error, report: &mut Report| {
            report.hint("try again");

            if error.to_string().contains("seen") {
                report.already_shown();
            }
        });

        let code = fake.run(app().errors(errors), |scope, _| body(scope));
        assert_eq!(code, ExitCode::FAILURE);
        fake.stderr.text()
    };

    let failing = |scope: &Scope, message| {
        let step = scope.step("building");
        step.run(|_| Err::<(), _>(error(message)))
    };

    let outside = told(&|_| Err(anyhow::Error::from(error("no disk")).context("Starting")));
    assert_text(
        &outside,
        "✗  error Starting\n   cause no disk\nHint: try again\n",
    );

    let by_a_task = "✗   0.0s ship building · no disk\nHint: try again\n";
    assert_text(&told(&|scope| Ok(failing(scope, "no disk")?)), by_a_task);

    let with_context = told(&|scope| {
        failing(scope, "no disk").map_err(|e| anyhow::Error::from(e).context("Starting"))
    });
    assert_text(&with_context, &format!("{by_a_task}✗  error Starting\n"));

    // What the application says was shown only leaves hints, each once.
    let shown = told(&|_| Err(error("seen already").into()));
    assert_text(&shown, "Hint: try again\n");

    let shown = told(&|scope| Ok(failing(scope, "seen already")?));
    assert_text(&shown, "✗   0.0s ship building · failed\nHint: try again\n");

    let found = told(&|scope| {
        scope.step("checking").run(|scope| {
            scope.emit(Diagnostic::error("unknown key `tiemout`"));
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

    let code = fake.run(app(), |scope, _| {
        let outcomes = scope
            .parallel("check")
            .run([("api", ())], |_, ()| Err::<(), _>(error("no")));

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
    let code = |body: &dyn Fn(&Scope, &Presenter) -> io::Result<ExitCode>| {
        let errors = Errors::new().on(|error: &io::Error, report| {
            if error.kind() == io::ErrorKind::NotFound {
                report.exit_with(2);
            }
        });

        Fake::piped().run(app().errors(errors), body)
    };

    let not_found = || Err(io::Error::from(io::ErrorKind::NotFound));

    assert_eq!(code(&|_, _| Ok(ExitCode::SUCCESS)), ExitCode::SUCCESS);
    assert_eq!(code(&|_, _| Ok(ExitCode::from(7))), ExitCode::from(7));
    assert_eq!(code(&|_, _| Err(error("no"))), ExitCode::FAILURE);
    assert_eq!(code(&|_, _| not_found()), ExitCode::from(2));

    // What went wrong after an interrupt most likely did because of it, while
    // it is up to the application whether it ended well.
    let interrupt = |presenter: &Presenter| presenter.interrupt().set();

    let interrupted = code(&|_, presenter| {
        interrupt(presenter);
        not_found()
    });

    assert_eq!(interrupted, ExitCode::from(130));

    let interrupted = code(&|_, presenter| {
        interrupt(presenter);
        Ok(ExitCode::SUCCESS)
    });

    assert_eq!(interrupted, ExitCode::SUCCESS);
}

#[test]
fn interrupted() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let drawn = Mutex::new(String::new());

    let code = fake.run(app(), |scope, presenter| {
        scope.print(List::new(["printed before"]));

        scope
            .parallel("deploy")
            .at_once(1)
            .run([("api", ()), ("web", ())], |scope, ()| {
                scope.step("building").run(|scope| {
                    scope.interrupt().set();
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

#[test]
fn ctrl_c_stops_a_group_with_an_interrupt_of_its_own() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let own = Interrupt::new();

    let code = fake.run(app(), |scope, presenter| {
        scope
            .parallel("deploy")
            .at_once(1)
            .interrupt(&own)
            .run([("api", ()), ("web", ())], |scope, ()| {
                scope.step("building").run(|scope| {
                    presenter.interrupt().set();
                    assert!(scope.interrupt().is_set());
                    Err::<(), _>(error("killed"))
                })
            })
            .into_result()
            .map(drop)
    });

    assert_eq!(code, ExitCode::from(130));
    assert!(!own.is_set());
}

/// Two steps which are stopped by an error, as in work which can't be dropped.
fn stopped(scope: &Scope) -> Result<(), anyhow::Error> {
    scope.step("deploy web").run(|scope| {
        scope
            .step("building")
            .run(|scope| {
                scope.step("compiling").run(|scope| {
                    scope.interrupt().set();
                    Err::<(), _>(error("interrupted"))
                })
            })
            .map_err(|e| anyhow::Error::from(e).context("cannot build"))
    })
}

#[test]
fn errors_after_an_interrupt_cancel() {
    for fake in [Fake::piped(), Fake::terminal().env("NO_COLOR", "1")] {
        let code = fake.run(app(), |scope, _| {
            stopped(scope).map_err(|e| e.context("Deploying"))
        });
        assert_eq!(code, ExitCode::from(130));
        fake.assert_shown("■   0.0s ship deploy web · cancelled in building › compiling\n");
    }

    let verbose = Flags {
        verbose: true,
        ..Flags::default()
    };

    let fake = Fake::piped();
    let code = fake.run(app().flags(verbose), |scope, _| stopped(scope));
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

    let code = fake.run(app(), |_, presenter| {
        presenter.interrupt().set();
        Err::<(), _>(error("no disk"))
    });

    assert_eq!(code, ExitCode::from(130));
    fake.assert_shown("✗  error no disk\n");
}

#[test]
fn what_failed_before_an_interrupt_stays_failed() {
    let fake = Fake::piped();

    let code = fake.run(app(), |scope, presenter| {
        scope.step("deploy web").run(|scope| {
            let built = scope
                .step("building")
                .run(|_| Err::<(), _>(error("no disk")));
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

        let code = fake.run(app().flags(flags), |scope, presenter| {
            scope.watch("serve").run(|watch| {
                watch.build("build").run(|_| {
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

    let code = fake.run(app(), |scope, presenter| {
        scope
            .parallel("deploy")
            .at_once(1)
            .run([("api", false), ("web", true)], |_, is_last| {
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

    let code = fake.run(app(), |scope, presenter| {
        scope.watch("serve").run(|watch| {
            watch.build("build").run(|_| ok())?;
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

    let code = fake.run(app(), |scope, presenter| {
        let watch = scope.watch("serve");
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

    let code = fake.run(app(), |scope, presenter| {
        scope.step("building").run(|scope| {
            scope.print(List::new(["printed before"]));
            fake.pass(1000);
            presenter.tick();
            panics(&fake, presenter);
            ok()
        })
    });

    assert_eq!(code, ExitCode::from(101));
    fake.assert_shown(expected);

    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (app, _) = App::new(app(), fake.outside());
    let presenter = app.presenter.clone();

    let step = app.step("building");

    let body = step.run_async(async |scope| {
        scope.print(List::new(["printed before"]));
        pause().await;
        fake.pass(1000);
        presenter.tick();
        panics(&fake, &presenter);
        ok()
    });

    let mut future = pin!(app.run_async(|_| body));
    assert!(poll(future.as_mut()).is_pending());
    assert_eq!(poll(future), Poll::Ready(ExitCode::from(101)));
    fake.assert_shown(expected);
}

const IMAGES: &str = "delete 14 images older than 90 days?";

fn delete_images(scope: &Scope) -> Result<bool, Error> {
    scope
        .step("removing old images")
        .run(|scope| scope.confirm(IMAGES, "pass `--yes` to agree to it").ask())
}

#[test]
fn asking_while_tasks_run() {
    let (fake, user) = Fake::attended();

    let code = fake.run(app(), |scope, presenter| {
        let group = scope.group("deploy", 5);
        group.task("status").ok();
        let api = group.task("api");
        let web = group.task("web");
        fake.pass(1000);
        presenter.tick();

        user.meanwhile(move || {
            api.warning("answered slowly");
            api.ok();
        });

        user.act([Act::Type("y")]);
        let answer = delete_images(&web)?;
        assert!(answer);
        web.ok();
        Ok::<_, Error>(())
    });

    assert_eq!(code, ExitCode::SUCCESS);

    assert_text(
        &user.seen()[0],
        "
✓   0.0s status deploy 1/5
         1 task goes on in the meantime
?    ask web    delete 14 images older than 90 days? [y/N] ",
    );

    fake.assert_shown(
        "
✓   0.0s status deploy 1/5
?    ask web    delete 14 images older than 90 days? · yes
!   warn api    answered slowly
✓   1.0s api    deploy 2/5
✓   1.0s web    deploy 3/5
✓   1.0s ship deploy · 3 ok · 2 not started
",
    );
}

#[test]
fn asking_in_a_nested_task() {
    let (fake, user) = Fake::attended();
    user.act([Act::Type("y")]);

    let code = fake.run(app(), |scope, _| {
        scope.step("building").run(|scope| {
            scope
                .parallel("images")
                .at_once(1)
                .run([("api", false), ("web", true)], |scope, asks| {
                    if asks {
                        delete_images(scope)?;
                    }

                    Ok::<_, Error>(())
                })
                .into_result()
                .map(drop)
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);

    fake.assert_shown(
        "
?    ask web: delete 14 images older than 90 days? · yes
✓   0.0s ship building · 2 ok
",
    );
}

#[test]
fn asking_for_something_typed() {
    let body = |scope: &Scope, user: &User| {
        user.act([
            Act::Type("1.8.3 "),
            Act::Type(""),
            Act::Type("perhaps"),
            Act::Type("n"),
            Act::Type("hunter2"),
        ]);

        let version = scope.input("which version?", "pass `--version`");
        assert_eq!(version.clone().ask()?, "1.8.3");
        assert_eq!(version.default("2.0.0").ask()?, "2.0.0");
        assert!(!scope.confirm("sure?", "pass `--yes`").ask()?);
        let secret = scope.secret("password for registry.example.com?", "set `PASSWORD`");
        assert_eq!(secret.ask()?, "hunter2");
        Ok::<_, Error>(())
    };

    let (fake, user) = Fake::attended();
    assert_eq!(
        fake.run(app(), |scope, _| body(scope, &user)),
        ExitCode::SUCCESS
    );
    assert!(!fake.stderr.text().contains("hunter2"));

    fake.assert_shown(
        "
?    ask which version? · 1.8.3
?    ask which version? · 2.0.0
?    ask sure? · no
?    ask password for registry.example.com? · given
",
    );

    // Nothing is taken back in plain output.
    let (fake, user) = Fake::attended();
    let fake = fake.env("SHIP_PLAIN", "1");
    assert_eq!(
        fake.run(app(), |scope, _| body(scope, &user)),
        ExitCode::SUCCESS
    );
    assert!(!fake.stderr.text().contains('\x1b'));

    fake.assert_shown(
        "
?    ask which version? 1.8.3 
?    ask which version? [2.0.0] 
?    ask sure? [y/N] perhaps
         answer `y` or `n`
?    ask sure? [y/N] n
?    ask password for registry.example.com? 
",
    );
}

#[test]
fn what_is_up_is_said_before_a_question() {
    let (fake, user) = Fake::attended();
    let fake = fake.env("SHIP_PLAIN", "1");
    user.act([Act::Type("y")]);

    let code = fake.run(app(), |scope, _| {
        scope.watch("serve").run(|watch| {
            watch.serving("http://127.0.0.1:8080");
            assert!(watch.confirm("stop?", "pass `--yes`").ask()?);
            Ok::<_, Error>(())
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);

    assert_text(
        &user.seen()[0],
        "
●        ship serve · http://127.0.0.1:8080
?    ask stop? [y/N] ",
    );
}

#[test]
fn a_refused_answer_says_what_is_wanted() {
    let body = |scope: &Scope, user: &User| {
        let group = scope.group("deploy", 2);
        let api = group.task("api");
        let web = group.task("web");

        user.act(["maybe", "perhaps", "y"].map(Act::Type));
        assert!(web.confirm("sure?", "pass `--yes`").ask()?);
        user.act(["  ", "1.8.3"].map(Act::Type));
        web.input("which version?", "pass `--version`").ask()?;
        user.act(["", "hunter2"].map(Act::Type));
        web.secret("password?", "set `PASSWORD`").ask()?;

        api.ok();
        web.ok();
        Ok::<_, Error>(())
    };

    let (fake, user) = Fake::attended();
    assert_eq!(
        fake.run(app(), |scope, _| body(scope, &user)),
        ExitCode::SUCCESS
    );
    let seen = user.seen();

    assert_text(
        &seen[0],
        "
         1 task goes on in the meantime
?    ask web sure? [y/N] ",
    );

    // The reason is there once, however often an answer is refused.
    for seen in &seen[1..3] {
        assert_text(
            seen,
            "
         1 task goes on in the meantime
         answer `y` or `n`
?    ask web sure? [y/N] ",
        );
    }

    assert_text(
        &seen[4],
        "
?    ask web sure? · yes
         1 task goes on in the meantime
         this needs an answer
?    ask web which version? ",
    );

    assert_text(
        &seen[6],
        "
?    ask web sure? · yes
?    ask web which version? · 1.8.3
         1 task goes on in the meantime
         this needs an answer
?    ask web password? ",
    );

    fake.assert_shown(
        "
?    ask web sure? · yes
?    ask web which version? · 1.8.3
?    ask web password? · given
✓   0.0s api deploy 1/2
✓   0.0s web deploy 2/2
✓   0.0s ship deploy · 2 ok
",
    );

    // It is written each time in plain output, and stays.
    let (fake, user) = Fake::attended();
    let fake = fake.env("SHIP_PLAIN", "1");
    assert_eq!(
        fake.run(app(), |scope, _| body(scope, &user)),
        ExitCode::SUCCESS
    );
    assert!(!fake.stderr.text().contains("hunter2"));
    let shown = fake.stderr.text();
    assert_eq!(shown.matches("answer `y` or `n`\n").count(), 2);
    assert_eq!(shown.matches("this needs an answer\n").count(), 2);
}

#[test]
fn a_long_answer_is_taken_back() {
    let (fake, user) = Fake::attended();
    let name = "a-name-which-is-a-lot-longer-than-what-is-left-of-the-line-it-is-on";

    _ = fake.run(app(), |scope, _| {
        scope.warning("stays");
        user.act([Act::Type(name)]);
        scope.input("what is it called?", "pass `--name`").ask()?;
        Ok::<_, Error>(())
    });

    let shown = fake.stderr.shown(usize::from(COLUMNS)).replace('\n', "");
    assert_eq!(
        shown,
        format!("!   warn stays?    ask what is it called? · {name}")
    );
}

#[test]
fn asking_without_a_terminal() {
    let fake = Fake::piped();

    let code = fake.run(app(), |scope, _| {
        scope
            .parallel("deploy")
            .run([("web", ())], |scope, ()| delete_images(scope))
            .into_result()
            .map(drop)
    });

    assert_eq!(code, ExitCode::FAILURE);

    let shown = fake.stderr.text();
    assert_text(
        &shown,
        "
✗   0.0s removing old images · cannot ask without a terminal
   cause delete 14 images older than 90 days?
Hint: pass `--yes` to agree to it
✗   0.0s ship deploy web · failed
",
    );
}

#[test]
fn interrupting_a_question() {
    let (fake, user) = Fake::attended();

    let code = fake.run(app(), |scope, presenter| {
        let interrupt = presenter.interrupt().clone();
        user.meanwhile(move || interrupt.set());
        user.act([Act::Wait]);
        let error = delete_images(scope).unwrap_err();

        // Nothing more is asked.
        assert!(delete_images(scope).is_err());
        assert_eq!(user.seen().len(), 1);
        Err::<(), _>(error)
    });

    assert_eq!(code, ExitCode::from(130));
    assert!(user.restored.load(Ordering::Relaxed) > 0);

    fake.assert_shown(
        "
?    ask delete 14 images older than 90 days? [y/N] 
■   0.0s ship removing old images · cancelled
■   0.0s ship removing old images · cancelled
",
    );
}

#[test]
fn the_interrupt_of_a_group_ends_its_question() {
    let (fake, user) = Fake::attended();
    let own = Interrupt::new();

    let code = fake.run(app(), |scope, presenter| {
        let interrupt = own.clone();
        user.meanwhile(move || interrupt.set());
        user.act([Act::Wait]);

        let group = scope.parallel("deploy").interrupt(&own);
        let outcomes = group.run([("web", ())], |scope, ()| delete_images(scope));
        let outcomes = outcomes.into_iter().collect::<Vec<_>>();
        assert!(matches!(outcomes[..], [crate::Outcome::Cancelled(..)]));
        assert!(!presenter.interrupt().is_set());
        ok()
    });

    assert_eq!(code, ExitCode::SUCCESS);
}

#[test]
fn nothing_more_to_read() {
    let (fake, user) = Fake::attended();
    user.act([Act::End]);
    let code = fake.run(app(), |scope, _| delete_images(scope).map(drop));
    assert_eq!(code, ExitCode::FAILURE);

    fake.assert_shown(
        "
?    ask delete 14 images older than 90 days? [y/N] 
✗   0.0s ship removing old images · there was no answer
   cause delete 14 images older than 90 days?
Hint: pass `--yes` to agree to it
",
    );
}

#[test]
fn a_question_is_asked_again_after_what_gets_in_its_way() {
    let (fake, user) = Fake::attended();

    _ = fake.run(app(), |scope, presenter| {
        // Such as a panic of another task.
        thread::scope(|threads| {
            let (asked, is_asked) = std::sync::mpsc::channel();
            let (go_on, may_go_on) = std::sync::mpsc::channel();

            user.meanwhile(move || {
                asked.send(()).unwrap();
                may_go_on.recv().unwrap();
            });

            user.act([Act::Stop, Act::Type("y")]);
            let screen = user.screen.clone();

            threads.spawn(move || {
                is_asked.recv().unwrap();
                let mut stderr = screen;
                presenter.aside(|| io::Write::write_all(&mut stderr, b"panicked: boom\n").unwrap());
                go_on.send(()).unwrap();
            });

            scope.confirm("sure?", "pass `--yes`").ask()
        })?;

        Ok::<_, Error>(())
    });

    fake.assert_shown(
        "
?    ask sure? [y/N] 
panicked: boom
?    ask sure? [y/N] 
?    ask sure? · yes
",
    );
}

#[test]
fn a_program_has_the_terminal() {
    let (fake, user) = Fake::attended();

    _ = fake.run(app(), |scope, presenter| {
        scope.step("editing").run(|scope| {
            presenter.tick();

            let terminal = scope.interactive();
            let mut stderr = fake.stderr.clone();
            io::Write::write_all(&mut stderr, b"an editor\n")?;
            scope.warning("held back");
            // It is not its own turn which this would wait for.
            user.act([Act::Type("y")]);
            scope.confirm("save?", "pass `--save`").ask().unwrap();
            drop(terminal);

            assert!(user.restored.load(Ordering::Relaxed) > 0);
            scope.result("saved");
            ok()
        })
    });

    fake.assert_shown(
        "
an editor
?    ask save? · yes
!   warn held back
✓   0.0s ship editing · saved
",
    );
}

/// Fail if `f` takes forever, such as by waiting for itself.
fn in_time<T>(f: impl FnOnce() -> T + Send + 'static) -> T
where
    T: Send + 'static,
{
    let (sender, done) = std::sync::mpsc::channel();

    thread::spawn(move || {
        _ = sender.send(f());
    });

    done.recv_timeout(Duration::from_secs(20))
        .expect("it panics or hangs")
}

#[test]
fn who_has_the_terminal_does_not_wait_for_it() {
    let (fake, user) = Fake::attended();

    let code = in_time({
        let (fake, user) = (fake.clone(), user.clone());

        move || {
            fake.run(app(), |scope, _| {
                let task = scope.step("editing");
                let terminal = task.interactive();

                // The same one, and one which is started in it.
                user.act([Act::Type("y"), Act::Type("a")]);
                assert!(task.confirm("same?", "pass `--yes`").ask()?);
                let step = task.step("naming");
                assert_eq!(step.input("step?", "pass `--name`").ask()?, "a");

                // A program in a program, where the outer one still needs it.
                drop(step.interactive());
                assert!(user.is_held.load(Ordering::Relaxed));

                // A task of a group in it, on another thread.
                user.act([Act::Type("b")]);
                let group = step.group("files", 1);
                let file = group.task("file");
                let asking = || file.secret("thread?", "set `SECRET`").ask();
                let answer = thread::scope(|threads| threads.spawn(asking).join().unwrap());
                assert_eq!(answer?, "b");

                drop(terminal);
                assert!(!user.is_held.load(Ordering::Relaxed));
                Ok::<_, Error>(())
            })
        }
    });

    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(user.seen().len(), 3);
}

#[test]
fn others_wait_until_the_terminal_is_taken_back() {
    let (fake, user) = Fake::attended();

    let code = in_time({
        let (fake, user) = (fake.clone(), user.clone());

        move || {
            fake.run(app(), |scope, _| {
                let group = scope.group("deploy", 2);
                let (api, web) = (group.task("api"), group.task("web"));
                let terminal = web.interactive();

                let mut asking = pin!(api.confirm("other?", "pass `--yes`").ask_async());
                assert!(poll(asking.as_mut()).is_pending());
                let mut program = pin!(scope.interactive_async());
                assert!(poll(program.as_mut()).is_pending());
                thread::sleep(Duration::from_millis(20));
                assert_eq!(user.seen().len(), 0);

                user.act([Act::Type("y"), Act::Type("n")]);
                assert!(web.confirm("own?", "pass `--yes`").ask()?);
                assert!(poll(program.as_mut()).is_pending());
                drop(terminal);

                // Which of them is first is up to the thread which asks.
                let (mut answer, mut had_turn) = (None, false);

                while answer.is_none() || !had_turn {
                    if answer.is_none()
                        && let Poll::Ready(answered) = poll(asking.as_mut())
                    {
                        answer = Some(answered?);
                    }

                    had_turn = had_turn || poll(program.as_mut()).is_ready();
                    thread::yield_now();
                }

                assert_eq!(answer, Some(false));
                Ok::<_, Error>(())
            })
        }
    });

    assert_eq!(code, ExitCode::SUCCESS);
    let seen = user.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("own?"), "{seen:?}");
    assert!(seen[1].contains("other?"), "{seen:?}");
}

#[test]
fn a_question_is_given_up_on_once_what_asks_is_over() {
    let (fake, user) = Fake::attended();

    let code = in_time({
        let (fake, user) = (fake.clone(), user.clone());

        move || {
            fake.run(app(), |scope, _| {
                let step = scope.step("publishing");
                let scope = Scope::clone(&step);
                user.meanwhile(move || step.ok());
                user.act([Act::Wait]);

                // It is over while the question is there, and before it is.
                for _ in 0..2 {
                    let error = scope.confirm("sure?", "pass `--yes`").ask().unwrap_err();
                    assert_eq!(error.to_string(), "cannot ask in something which is over");
                }

                assert_eq!(user.seen().len(), 1);
                scope.confirm("sure?", "pass `--yes`").ask().map(drop)
            })
        }
    });

    // Nobody pressed Ctrl-C.
    assert_eq!(code, ExitCode::FAILURE);
}

#[test]
fn interrupting_a_question_of_a_scope() {
    let (fake, user) = Fake::attended();

    let code = in_time({
        let (fake, user) = (fake.clone(), user.clone());

        move || {
            fake.run(app(), |scope, _| {
                let step = scope.step("publishing");
                let interrupt = step.interrupt();
                let terminal = step.interactive();
                let other = scope.clone();

                user.meanwhile(move || interrupt.set());
                user.act([Act::Wait]);
                assert!(step.confirm("sure?", "pass `--yes`").ask().is_err());

                // One which waits for its turn is given up on as well.
                let error = other.confirm("other?", "pass `--yes`").ask().unwrap_err();
                drop(terminal);
                Err::<(), _>(error)
            })
        }
    });

    assert_eq!(code, ExitCode::from(130));
    assert_eq!(user.seen().len(), 1);
}

#[test]
fn asking_in_a_future() {
    let (fake, user) = Fake::attended();
    let (app, _) = App::new(app(), fake.outside());
    let (asked, is_asked) = std::sync::mpsc::channel();

    let body = {
        let user = user.clone();

        async move |scope: Scope| {
            for act in [Act::Wait, Act::Type("y")] {
                let is_answered = matches!(act, Act::Type(..));
                let asked = asked.clone();
                user.meanwhile(move || asked.send(()).unwrap());
                user.act([act]);

                let mut question = Box::pin(scope.confirm("sure?", "pass `--yes`").ask_async());

                if is_answered {
                    assert!(question.await?);
                } else {
                    // Others go on, and it is taken back once nobody waits for it.
                    assert!(poll(question.as_mut()).is_pending());
                    pause().await;
                }
            }

            Ok::<_, Error>(())
        }
    };

    let mut future = pin!(app.run_async(body));
    assert!(poll(future.as_mut()).is_pending());
    is_asked.recv().unwrap();

    let code = loop {
        if let Poll::Ready(code) = poll(future.as_mut()) {
            break code;
        }

        thread::yield_now();
    };

    assert_eq!(code, ExitCode::SUCCESS);
    fake.assert_shown("?    ask sure? [y/N] \n?    ask sure? · yes\n");
}

/// A host where what is typed is there as soon as it is told so.
#[derive(Default)]
struct Page {
    screen: Buf,
    /// Whether what is written isn't shown in a terminal.
    is_piped: bool,
    /// `None` is the end of what is typed.
    lines: Mutex<VecDeque<Option<&'static str>>>,
    secrets: AtomicU64,
    reader: Mutex<Option<Waker>>,
}

impl Page {
    fn type_lines(&self, lines: impl IntoIterator<Item = Option<&'static str>>) {
        self.lines.lock().unwrap().extend(lines);
        let reader = self.reader.lock().unwrap().take();
        reader.into_iter().for_each(Waker::wake);
    }

    #[track_caller]
    fn assert_shown(&self, expected: &str) {
        assert_text(&self.screen.shown(usize::from(COLUMNS)), expected);
    }
}

impl Host for Page {
    fn size(&self) -> Option<(u16, u16)> {
        (!self.is_piped).then_some((COLUMNS, 24))
    }

    fn now(&self) -> Duration {
        Duration::ZERO
    }

    fn write(&self, text: &[u8]) {
        io::Write::write_all(&mut self.screen.clone(), text).unwrap();
    }

    fn start(&self, _: bool, _: Box<dyn Fn() + Send + Sync>) {}

    fn has_keyboard(&self) -> bool {
        true
    }

    fn read_line(&self, is_secret: bool) -> BoxFuture<'_, Option<String>> {
        Box::pin(future::poll_fn(move |cx| {
            let Some(line) = self.lines.lock().unwrap().pop_front() else {
                *self.reader.lock().unwrap() = Some(cx.waker().clone());
                return Poll::Pending;
            };

            if is_secret {
                self.secrets.fetch_add(1, Ordering::Relaxed);
            } else if let Some(line) = line {
                self.write(format!("{line}\n").as_bytes());
            }

            Poll::Ready(line.map(String::from))
        }))
    }
}

#[test]
fn asking_in_a_host() {
    let page = Arc::new(Page::default());

    let app = app().host(page.clone()).start();

    let mut future = pin!(app.run_async(async |scope| {
        let deploy = scope.parallel("deploy").at_once(3);
        let names = ["api", "web", "status"].map(|name| (name, name));

        let outcomes = deploy.run_async(names, async |scope, name| {
            if name == "status" {
                pause().await;
            } else {
                let version = scope.input("which version?", "pass `--version`");
                scope.result(version.ask_async().await?);
            }

            Ok::<_, Error>(())
        });

        outcomes.await.into_result()?;
        let secret = scope.secret("password?", "set `PASSWORD`").ask_async();
        assert_eq!(secret.await?, "hunter2");
        Ok::<_, Error>(())
    }));

    let asked = "
         2 tasks go on in the meantime
?    ask api    which version? ";

    // The other question waits for its turn, and what is over for the answer.
    for _ in 0..3 {
        assert!(poll(future.as_mut()).is_pending());
        page.assert_shown(asked);
    }

    page.type_lines(["", "118"].map(Some));
    assert!(poll(future.as_mut()).is_pending());

    page.assert_shown(
        "
?    ask api    which version? · 118
✓   0.0s status deploy 1/3
✓   0.0s api    deploy 2/3 · 118
?    ask web    which version? ",
    );

    page.type_lines(["42", "", "hunter2"].map(Some));
    let code = poll(future.as_mut());
    assert_eq!(code, Poll::Ready(ExitCode::SUCCESS));
    assert_eq!(page.secrets.load(Ordering::Relaxed), 2);
    assert!(!page.screen.text().contains("hunter2"));
}

#[test]
fn leaving_the_terminal_to_a_program_in_a_host() {
    let page = Arc::new(Page::default());

    let app = app().host(page.clone()).start();

    let mut future = pin!(app.run_async(async |scope| {
        let group = scope.group("deploy", 2);
        let (api, web) = (group.task("api"), group.task("web"));
        let terminal = web.interactive_async().await;

        let mut other = pin!(api.confirm("other?", "pass `--yes`").ask_async());
        let mut program = Box::pin(api.interactive_async());
        assert!(poll(other.as_mut()).is_pending());
        assert!(poll(program.as_mut()).is_pending());

        let step = web.step("editing");
        page.type_lines([Some("y")]);
        drop(step.interactive_async().await);
        assert!(step.confirm("own?", "pass `--yes`").ask_async().await?);

        page.type_lines([Some("n")]);
        assert!(poll(other.as_mut()).is_pending());
        drop(terminal);
        assert!(!other.await?);
        drop(program.as_mut().await);
        drop(program);

        // It ends while it waits for its turn.
        let terminal = web.interactive_async().await;
        let mut late = pin!(api.confirm("late?", "pass `--yes`").ask_async());
        assert!(poll(late.as_mut()).is_pending());
        api.ok();
        drop(terminal);
        let error = late.await.unwrap_err();
        assert_eq!(error.to_string(), "cannot ask in something which is over");
        Ok::<_, Error>(())
    }));

    let code = poll(future.as_mut());
    assert_eq!(code, Poll::Ready(ExitCode::SUCCESS));
}

#[test]
fn giving_up_on_a_question_in_a_host() {
    let page = Arc::new(Page::default());

    let app = app().host(page.clone()).start();

    let mut future = pin!(app.run_async(async |scope| {
        let confirm = scope.confirm("sure?", "pass `--yes`");

        // It is taken back once nobody waits for it.
        let mut dropped = Box::pin(confirm.clone().ask_async());
        assert!(poll(dropped.as_mut()).is_pending());
        drop(dropped);

        page.type_lines([None]);
        let error = confirm.clone().ask_async().await.unwrap_err();
        assert_eq!(error.to_string(), "there was no answer");

        // Nothing could wait for it without a future.
        let error = confirm.clone().ask().unwrap_err();
        assert_eq!(error.to_string(), "cannot ask without a terminal");

        let mut interrupted = pin!(confirm.clone().ask_async());
        assert!(poll(interrupted.as_mut()).is_pending());
        scope.interrupt().set();
        let error = interrupted.await.unwrap_err();

        // Nothing more is asked.
        assert!(confirm.ask_async().await.is_err());
        Err::<(), _>(error)
    }));

    let code = poll(future.as_mut());
    assert_eq!(code, Poll::Ready(ExitCode::from(130)));
    page.assert_shown(&"?    ask sure? [y/N] \n".repeat(3));
}

#[test]
fn a_future_which_asks_can_be_sent() {
    fn is_send(_: impl Send) {}

    let scope = Recorder::new();
    is_send(scope.confirm("sure?", "pass `--yes`").ask_async());
    is_send(scope.interactive_async());
    is_send(scope.interactive());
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

    future::poll_fn(move |cx| {
        if std::mem::replace(&mut paused, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

#[test]
fn dropping_a_future_ends_the_run() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (app, _) = App::new(app(), fake.outside());

    let body = app.step("building").run_async(async |_| {
        pause().await;
        ok()
    });

    {
        let mut future = Box::pin(app.run_async(|_| body));
        assert!(poll(future.as_mut()).is_pending());
        fake.assert_shown("⠋   0.0s ship building\n");
    }

    fake.assert_shown("■   0.0s ship building · cancelled\n");
}

#[test]
fn nothing_is_shown_once_it_is_over() {
    let fake = Fake::terminal();
    let mut left = None;

    let code = fake.run(app(), |scope, _| {
        let group = scope.group("deploy", 2);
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

#[test]
fn ending_by_hand() {
    let fake = Fake::piped();
    let (app, _) = App::new(app(), fake.outside());
    let left = app.step("serving");

    let result = app.step("building").end(Err::<(), _>(error("no disk")));
    assert_eq!(app.end(result), ExitCode::FAILURE);

    fake.assert_shown(
        "
✗   0.0s ship building · no disk
■   0.0s ship serving · cancelled
",
    );

    left.ok();

    let (app, _) = App::new(self::app(), Fake::piped().outside());
    let code = app.end(Ok::<_, Error>(ExitCode::from(7)));
    assert_eq!(code, ExitCode::from(7));
}

#[test]
fn ending_on_another_thread() {
    let fake = Fake::piped();
    let (app, _) = App::new(app(), fake.outside());
    let step = app.step("building");

    let code = thread::spawn(move || {
        step.ok();
        app.end(ok())
    });

    assert_eq!(code.join().unwrap(), ExitCode::SUCCESS);
    fake.assert_shown("✓   0.0s ship building\n");
}

#[test]
fn dropping_an_app_puts_the_terminal_in_order() {
    let (fake, user) = Fake::attended();
    let (app, _) = App::new(app(), fake.outside());
    let step = app.step("building");
    fake.assert_shown("⠋   0.0s ship building\n");
    assert_eq!(user.restored.load(Ordering::Relaxed), 0);

    drop(app);
    fake.assert_shown("■   0.0s ship building · cancelled\n");
    assert_ne!(user.restored.load(Ordering::Relaxed), 0);
    step.ok();
    fake.assert_shown("■   0.0s ship building · cancelled\n");
}

#[test]
fn a_panic_before_the_future_is_caught() {
    let (app, _) = App::new(app(), Fake::piped().outside());

    #[allow(unreachable_code)]
    let body = |_| {
        std::panic::resume_unwind(Box::new("boom"));
        future::ready(ok())
    };

    let code = poll(pin!(app.run_async(body)));
    assert_eq!(code, Poll::Ready(ExitCode::from(101)));
}

/// Ends an app, with what is left of it.
fn outlived(fake: &Fake) -> [Scope; 2] {
    let (app, _) = App::new(app(), fake.outside());
    let step = app.step("building");
    let scopes = [Scope::clone(&app), Scope::clone(&step)];
    step.ok();
    assert_eq!(app.end(ok()), ExitCode::SUCCESS);
    scopes
}

#[test]
fn what_is_reported_to_an_app_which_is_over_is_ignored() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let scopes = outlived(&fake);
    let shown = fake.stderr.text();

    for scope in scopes {
        scope.activity("main.rs");
        scope.progress(1, 2);
        scope.output("printed\n");
        scope.result("3 files");
        scope.hint("try again");
        scope.warning("too late").hint("try again");
        scope.skip_task("too late");
        scope.step("testing").ok();
        scope.watch("serve").fail_with(&error("no port"));

        let group = scope.group("deploy", 1);
        let task = group.task("web");
        task.step("uploading").fail();
        _ = task.run(|_| Err::<(), _>(error("no replicas")));

        scope.print(List::new(["api"]));
        scope.emit(Diagnostic::error("unknown key"));
    }

    assert_eq!(fake.stderr.text(), shown);
}

#[test]
fn a_question_to_an_app_which_is_over_fails() {
    // NB: The user panics if they are asked, since there is nothing they do.
    let (fake, user) = Fake::attended();

    for scope in outlived(&fake) {
        let confirm = scope.confirm("sure?", "pass `--yes`");
        let error = confirm.clone().ask().unwrap_err();
        assert!(error.is_interrupted());

        let mut asked = pin!(confirm.ask_async());

        let answer = loop {
            if let Poll::Ready(answer) = poll(asked.as_mut()) {
                break answer;
            }

            thread::yield_now();
        };

        assert!(answer.is_err());
    }

    let page = Arc::new(Page::default());
    let app = app().host(page.clone()).start();
    let scope = Scope::clone(&app);
    drop(app);

    page.type_lines([Some("y")]);
    let confirm = scope.confirm("sure?", "pass `--yes`");
    let answer = poll(pin!(confirm.ask_async()));
    assert!(matches!(answer, Poll::Ready(Err(_))));

    assert!(user.seen().is_empty());
    page.assert_shown("");
}

#[test]
fn a_question_is_given_up_on_once_the_app_is_over() {
    let (fake, user) = Fake::attended();
    let (app, _) = App::new(app(), fake.outside());
    let scope = Scope::clone(&app);
    let (asked, is_asked) = std::sync::mpsc::channel();
    user.meanwhile(move || asked.send(()).unwrap());
    user.act([Act::Wait]);

    let answer = thread::spawn(move || scope.confirm("sure?", "pass `--yes`").ask());

    is_asked.recv().unwrap();
    drop(app);
    assert!(answer.join().unwrap().unwrap_err().is_interrupted());
}

#[test]
fn nothing_keeps_an_app_which_is_over() {
    let (app, _) = App::new(app(), Fake::piped().outside());
    let presenter = Arc::downgrade(&app.presenter);
    app.step("building").ok();
    assert_eq!(app.end(ok()), ExitCode::SUCCESS);
    assert!(presenter.upgrade().is_none());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_ends_the_program_unless_it_can_stop() {
    let pressed = native::pressed;

    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (app, _) = App::new(app(), fake.outside());
    let presenter = Arc::downgrade(&app.presenter);
    let step = app.step("building");

    assert_eq!(pressed(&presenter), None);
    assert!(step.interrupt().is_set());
    assert!(!step.is_over());
    assert_eq!(pressed(&presenter), Some(130));
    fake.assert_shown("■   0.0s ship building · cancelled\n");

    // There is nothing left which could stop by itself.
    let (app, _) = App::new(self::app(), Fake::piped().outside());
    let presenter = Arc::downgrade(&app.presenter);
    let scope = Scope::clone(&app);
    drop(app);
    assert_eq!(pressed(&presenter), Some(130));
    assert!(!scope.interrupt().is_set());

    drop(scope);
    assert!(presenter.upgrade().is_none());
    assert_eq!(pressed(&presenter), Some(130));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_ends_the_program_at_once_while_it_reads_input() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let (app, _) = App::new(app(), fake.outside());
    let presenter = Arc::downgrade(&app.presenter);
    let step = app.step("logging in");
    let terminal = step.interactive().reads_input();

    assert_eq!(native::pressed(&presenter), Some(130));
    assert!(step.interrupt().is_set());
    fake.assert_shown("■   0.0s ship logging in · cancelled\n");
    drop(terminal);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_only_asks_to_stop_while_a_program_has_the_terminal() {
    let (app, _) = App::new(app(), Fake::terminal().outside());
    let presenter = Arc::downgrade(&app.presenter);
    let _terminal = app.interactive();

    assert_eq!(native::pressed(&presenter), None);
    assert!(app.interrupt().is_set());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_only_asks_to_stop_once_input_has_been_read() {
    let (app, _) = App::new(app(), Fake::terminal().outside());
    let presenter = Arc::downgrade(&app.presenter);
    drop(app.interactive().reads_input());

    assert_eq!(native::pressed(&presenter), None);
    assert!(app.interrupt().is_set());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_ends_a_program_which_reads_piped_input() {
    let (app, _) = App::new(app(), Fake::piped().outside());
    let presenter = Arc::downgrade(&app.presenter);
    let _terminal = app.interactive().reads_input();

    assert_eq!(native::pressed(&presenter), Some(130));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn ctrl_c_at_a_question_only_asks_to_stop() {
    let (fake, user) = Fake::attended();

    let code = in_time({
        let (fake, user) = (fake.clone(), user.clone());

        move || {
            let (app, _) = App::new(app(), fake.outside());
            let presenter = Arc::downgrade(&app.presenter);
            user.meanwhile(move || assert_eq!(native::pressed(&presenter), None));
            user.act([Act::Wait]);

            let result = app.confirm("sure?", "pass `--yes`").ask();
            app.end(result.map(drop))
        }
    });

    assert_eq!(code, ExitCode::from(130));
}

#[test]
fn many_threads() {
    let fake = Fake::terminal().env("NO_COLOR", "1");

    let code = fake.run(app(), |scope, presenter| {
        let names = (0..8).map(|n| (n.to_string(), n));

        thread::scope(|threads| {
            threads.spawn(|| (0..100).for_each(|_| presenter.tick()));

            let outcomes = scope.parallel("deploy").at_once(8).run(names, |scope, n| {
                for done in 0..50 {
                    scope.progress(done, 50);
                    scope.warning(format_args!("{n}:{done}"));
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

/// Prints in three tasks of a group and outside of any, where `written` is what
/// stdout has so far.
fn print_in_tasks(fake: &Fake, written: impl Fn() -> String) -> ExitCode {
    fake.run(app(), |scope, presenter| {
        scope.print(List::new(["outside"]));
        let group = scope.group("deploy", 3);

        let api = group.task("api");
        api.step("listing").run(|scope| {
            scope.print(List::new(["api 1"]));
            ok()
        })?;

        let web = group.task("web");
        web.print(List::new(["web"]));
        api.print(List::new(["api 2"]));
        assert!(!written().contains("api 1"));

        fake.pass(1000);
        presenter.tick();
        api.ok();
        assert!(written().contains("api 1\napi 2\n"));

        let db = group.task("db");
        db.print(List::new(["db"]));
        _ = db.run(|_| Err::<(), _>(error("no replicas")));
        assert!(written().contains("\ndb\n"));
        assert!(!written().contains("web\n"));
        ok()
    })
}

#[test]
fn results_are_written_once_their_task_is_over() {
    let fake = Fake::piped();
    let code = print_in_tasks(&fake, || fake.stdout.text());
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(fake.stdout.text(), "api 1\napi 2\ndb\nweb\noutside\n");

    let fake = Fake::terminal().env("NO_COLOR", "1");
    let code = print_in_tasks(&fake, || fake.stdout.shown(usize::from(COLUMNS)));
    assert_eq!(code, ExitCode::SUCCESS);

    fake.assert_shown(
        "
✓   1.0s api deploy 1/3
api 1
api 2
✗   0.0s db  deploy 2/3 · no replicas
db
■   1.0s web deploy · cancelled
web
✗  error db  no replicas
✗   1.0s ship deploy · 1 ok · 1 failed · 1 cancelled
outside
",
    );
}

#[test]
fn data_is_written_as_it_is_once_the_run_is_over() {
    const BYTES: &[u8] = b"a {\n\tb\0\r\x1b[2J\xff}";

    for fake in [Fake::piped(), Fake::terminal()] {
        let stdout = fake.stdout.clone();
        let (app, _) = App::new(app(), fake.outside());

        app.print(List::new(["before"]));
        app.print(Data::new(BYTES));
        app.print(List::new(["after"]));
        assert!(!stdout.bytes().windows(BYTES.len()).any(|w| w == BYTES));
        assert_eq!(app.end(ok()), ExitCode::SUCCESS);

        let written = stdout.bytes();
        let expected = [b"before\n", BYTES, b"after\n"].concat();
        assert!(written.ends_with(&expected), "{written:?}");

        if !fake.is_terminal {
            assert_eq!(written, expected);
        }
    }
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

    let code = fake.run_in(app(), outside, |scope, _| {
        scope.print(List::new(["api"]));
        ok()
    });

    assert_eq!(code, ExitCode::FAILURE);
    fake.assert_shown("✗  error Writing to stdout\n   cause no space left\n");
}

/// What the builder and the running application say for stdout, stderr and live.
fn asked(fake: &Fake, builder: AppBuilder) -> [bool; 3] {
    let outside = fake.outside();
    let settled = builder.settle(&outside.env, outside.terminals);

    let expected = [
        settled.is_colored(Stream::Stdout),
        settled.is_colored(Stream::Stderr),
        settled.live,
    ];

    let code = fake.run(builder, |scope, _| {
        scope.step("asking").run(|scope| {
            let actual = [
                scope.is_colored(Stream::Stdout),
                scope.is_colored(Stream::Stderr),
                scope.is_live(),
            ];

            assert_eq!(actual, expected);
            ok()
        })
    });

    assert_eq!(code, ExitCode::SUCCESS);
    expected
}

#[test]
fn asking_whether_output_is_live_and_coloured() {
    assert_eq!(asked(&Fake::terminal(), app()), [true, true, true]);
    assert_eq!(asked(&Fake::piped(), app()), [false, false, false]);

    let fake = Fake::terminal().env("SHIP_PLAIN", "1");
    assert_eq!(asked(&fake, app()), [true, true, false]);

    let fake = Fake::piped().env("SHIP_COLOR", "yes");
    assert_eq!(asked(&fake, app()), [true, true, false]);

    let flags = Flags {
        color: Some(ColorChoice::Never),
        plain: true,
        ..Flags::default()
    };

    let builder = app().flags(flags);
    assert_eq!(asked(&Fake::terminal(), builder), [false, false, false]);
}

#[test]
fn the_builder_answers_for_what_it_runs_in() {
    for (is_piped, expected) in [(false, true), (true, false)] {
        let page = Arc::new(Page {
            is_piped,
            ..Page::default()
        });

        let builder = app().host(page.clone());
        assert_eq!(builder.is_live(), expected);
        assert_eq!(builder.is_colored(Stream::Stdout), expected);
        assert_eq!(builder.is_colored(Stream::Stderr), expected);

        let app = builder.start();
        assert_eq!(app.is_live(), expected);
        assert_eq!(app.is_colored(Stream::Stdout), expected);
    }
}

#[test]
fn a_recorder_is_neither_live_nor_coloured() {
    let recorder = Recorder::new();

    assert!(!recorder.is_live());
    assert!(!recorder.is_colored(Stream::Stdout));
    assert!(!recorder.is_colored(Stream::Stderr));
}

#[test]
fn ended_input_leaves_a_question_undecided() {
    let (fake, user) = Fake::attended();
    user.act([Act::End, Act::Type("n")]);

    let code = fake.run(app(), |scope, _| {
        let confirm = scope.confirm(IMAGES, "pass `--yes` to agree to it");

        assert_eq!(confirm.clone().try_ask()?, None);
        assert_eq!(confirm.try_ask()?, Some(false));
        Ok::<_, Error>(())
    });

    assert_eq!(code, ExitCode::SUCCESS);
    assert!(
        fake.stderr
            .text()
            .contains("Hint: pass `--yes` to agree to it")
    );
}

#[test]
fn whether_a_question_can_be_asked() {
    let (fake, user) = Fake::attended();
    user.act([Act::End]);

    let code = fake.run(app(), |scope, _| {
        assert!(scope.can_ask());

        // Nobody answers once the input ends, so it goes on without.
        let step = scope.step("removing old images");
        let inside = Scope::clone(&step);
        let yes = step.run(|scope| {
            scope
                .confirm(IMAGES, "pass `--yes` to agree to it")
                .ask_or(false)
        })?;

        assert!(!yes);
        assert!(!inside.can_ask());
        Ok::<_, Error>(())
    });

    assert_eq!(code, ExitCode::SUCCESS);
    assert!(
        fake.stderr
            .text()
            .contains("Hint: pass `--yes` to agree to it")
    );

    let fake = Fake::piped();

    let code = fake.run(app(), |scope, _| {
        assert!(!scope.can_ask());
        ok()
    });

    assert_eq!(code, ExitCode::SUCCESS);
}
