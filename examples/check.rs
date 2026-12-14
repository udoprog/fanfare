//! Diagnostics: findings about files, with a location and a hint. The exit code
//! is 1 if there are any.
//!
//! ```sh
//! cargo run --all-features --example check
//! ```

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use fanfare::{App, AppBuilder, Diagnostic, Flags, Scope, Severity};

/// Check the manifest of every service.
#[derive(Parser)]
pub struct Args {
    /// Treat warnings as errors.
    #[arg(long)]
    strict: bool,
    #[command(flatten)]
    flags: Flags,
}

const MANIFESTS: [(&str, &str); 4] = [
    (
        "services/api.toml",
        "image = \"api:latest\"\nreplicas = 3\ntimeout = \"30s\"\n",
    ),
    (
        "services/billing.toml",
        "image = \"billing@sha256:5f2a\"\nreplicas = 2\n",
    ),
    (
        "services/web.toml",
        "image = \"web@sha256:91c0\"\nreplicas = 3\ntiemout = \"30s\"\n",
    ),
    (
        "services/worker.toml",
        "image = \"worker@sha256:d07e\"\nreplicas = 1\n",
    ),
];

fn main() -> ExitCode {
    run(App::builder("ship"), Args::parse())
}

pub fn run(app: AppBuilder, args: Args) -> ExitCode {
    app.flags(args.flags).start().run(|scope| {
        scope
            .step("check")
            .run(|scope| check_all(scope, args.strict))
    })
}

fn check_all(scope: &Scope, strict: bool) -> io::Result<ExitCode> {
    let mut code = ExitCode::SUCCESS;

    for (n, (path, manifest)) in MANIFESTS.iter().enumerate() {
        scope.progress(n, MANIFESTS.len());
        scope.activity(path);
        wait(scope, 1300);

        for (number, line) in (1..).zip(manifest.lines()) {
            if let Some(diagnostic) = check(line, strict) {
                scope.emit(diagnostic.file(path).line(number).column(1));
                code = ExitCode::FAILURE;
            }
        }
    }

    Ok(code)
}

/// Look for something wrong with a line of a manifest.
fn check(line: &str, strict: bool) -> Option<Diagnostic> {
    let (key, value) = line.split_once(" = ")?;

    match key {
        "image" if !value.contains('@') => {
            let severity = if strict {
                Severity::Error
            } else {
                Severity::Warning
            };

            Some(
                Diagnostic::new(severity, "image has no digest")
                    .rule("unpinned-image")
                    .note("`latest` has changed 4 times in the last week")
                    .hint("run `ship pin api` to keep it at what it is now"),
            )
        }
        "image" | "replicas" | "timeout" => None,
        key => Some(
            Diagnostic::error(format_args!("unknown key `{key}`"))
                .rule("unknown-key")
                .hint("did you mean `timeout`?"),
        ),
    }
}

/// Stands in for the actual work.
fn wait(scope: &Scope, millis: u64) {
    let interrupt = scope.interrupt();
    interrupt.wait_timeout(Duration::from_millis(millis));
}
