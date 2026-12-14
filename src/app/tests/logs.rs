//! Runs where something is logged.

use tracing::{debug, info, warn};
use tracing_subscriber::prelude::*;

use super::*;
use crate::Table;

/// What an application does, without anything about how it is shown.
fn deploy(
    fake: &Fake,
    scope: &Scope,
    presenter: &Presenter,
    look: impl Fn() + Sync,
) -> Result<(), Error> {
    info!(target: "ship::config", file = "ship.toml", "found settings");
    debug!(target: "ship::config", "not shown");
    info!(target: "registry", "not shown either");

    let mut table = Table::new().column("service").number("revision");
    table.row(["api", "118"]);
    scope.print(table);

    scope
        .parallel("deploy")
        .at_once(1)
        .run([("api", 118), ("web", 42)], |scope, revision| {
            scope.step("building").run(|scope| {
                scope.progress(1, 3);
                fake.pass(1500);
                presenter.tick();
                look();
                let _logs = scope.span().entered();
                warn!(target: "registry", "answered slowly");
                ok()
            })?;

            if revision == 42 {
                scope.hint("run `ship logs web`");
                return Err(error("no replicas"));
            }

            scope.result(format_args!("revision {revision}"));
            ok()
        })
        .into_result()?;

    Ok(())
}

#[test]
fn everything_piped() {
    let fake = Fake::piped();
    let code = fake.run(app(), |scope, presenter| {
        deploy(&fake, scope, presenter, || ())
    });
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

    assert_text(
        &fake.stdout.text(),
        "SERVICE  REVISION\napi           118\n",
    );
}

#[test]
fn everything_on_a_terminal() {
    let fake = Fake::terminal().env("NO_COLOR", "1");
    let drawn = Mutex::new(Vec::new());

    let code = fake.run(app(), |scope, presenter| {
        deploy(&fake, scope, presenter, || {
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
    let body = |scope: &Scope, _: &Presenter| {
        debug!(target: "ship_image", "from a crate of the application");
        warn!(target: "registry", "from somewhere else");
        scope.step("building").run(|_| ok())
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

/// Logs something the first time it is called.
struct Logged(&'static str, AtomicBool);

impl Logged {
    fn new(message: &'static str) -> Self {
        Self(message, AtomicBool::new(false))
    }

    fn call(&self) {
        if !self.1.swap(true, Ordering::Relaxed) {
            info!(target: "ship", "{}", self.0);
        }
    }
}

struct LoggingWriter(Box<dyn io::Write + Send>, Logged);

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
    let logged = |replace: &dyn Fn(Outside, Logged) -> Outside| {
        let fake = Fake::terminal().env("NO_COLOR", "1");
        let outside = replace(fake.outside(), Logged::new("from within"));

        let code = fake.run_in(app(), outside, |scope, _| {
            scope.step("building").run(|scope| {
                fake.pass(1000);
                scope.progress(1, 3);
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
fn logs_of_a_subscriber_of_the_application() {
    let fake = Fake::piped().env("RUST_LOG", "off");
    let layer = LogLayer::new();
    let subscriber = tracing_subscriber::registry().with(layer.clone());

    tracing::subscriber::with_default(subscriber, || {
        info!(target: "ship", "too early");

        let (app, filter) = App::new(app().logs(&layer), fake.outside());
        assert!(filter.is_none());

        let step = app.step("building");
        step.span().in_scope(|| warn!(target: "ship", "in a step"));
        info!(target: "ship", "outside");
        step.ok();

        let presenter = Arc::downgrade(&app.presenter);
        assert_eq!(app.end(ok()), ExitCode::SUCCESS);
        assert!(presenter.upgrade().is_none());
        info!(target: "ship", "too late");
    });

    fake.assert_shown(
        "
!   warn in a step
    info outside
✓   0.0s ship building
",
    );
}
