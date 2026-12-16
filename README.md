# fanfare

[<img alt="github" src="https://img.shields.io/badge/github-udoprog/fanfare-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/fanfare)
[<img alt="crates.io" src="https://img.shields.io/crates/v/fanfare.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/fanfare)
[<img alt="site" src="https://img.shields.io/badge/site-fanfare-e78ac3?style=for-the-badge" height="20">](https://udoprog.github.io/fanfare/)
[<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-fanfare-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/fanfare)
[<img alt="manual" src="https://img.shields.io/badge/manual-fanfare-b7410e?style=for-the-badge&logo=mdbook&logoColor=white" height="20">](https://udoprog.github.io/fanfare/#/manual/)
[<img alt="build status" src="https://img.shields.io/github/actions/workflow/status/udoprog/fanfare/ci.yml?branch=main&style=for-the-badge" height="20">](https://github.com/udoprog/fanfare/actions?query=branch%3Amain)

**fanfare** is an opinionated framework for command-line applications. You
describe what your program is doing: the tasks it runs, the steps they take,
how far along they are and how they ended. Fanfare takes care of how that
looks, from live progress in a terminal to plain lines in CI.

Logs from `tracing` and `log`, warnings, errors and hints all become part of
the same output, including those from your dependencies. Every application
built with fanfare shares the same look and feel, and it gets better as the
library does.

**[Read the manual][manual]** for every concept in full, or look at the
[examples].

<br>

## Getting started

```sh
cargo add fanfare
```

This is a whole application, called `ship`:

```rust
use std::process::ExitCode;
use std::time::Duration;
use std::{io, thread};

use fanfare::{App, Error, List, Scope};

fn main() -> ExitCode {
    App::builder("ship").start().run(deploy_all)
}

fn deploy_all(scope: &Scope) -> Result<(), Error> {
    let services = ["api", "docs"];

    scope
        .parallel("deploy")
        .run(services.map(|name| (name, name)), deploy)
        .into_result()?;

    scope.print(List::new(services.map(|name| format!("https://{name}.example.com"))));
    Ok(())
}

fn deploy(scope: &Scope, service: &str) -> io::Result<()> {
    scope.step("uploading").run(upload)?;

    if service == "docs" {
        scope.step("migrating").skip("no database");
    }

    // What is logged from here on is shown with this task.
    let _logs = scope.span().entered();
    tracing::warn!(days = 6, "certificate expires soon");
    Ok(())
}

fn upload(scope: &Scope) -> io::Result<()> {
    for layer in 0..5 {
        scope.progress(layer, 5);
        // This stands in for the work.
        thread::sleep(Duration::from_millis(50));
    }

    scope.result("5 layers");
    Ok(())
}
```

In a terminal what runs is redrawn in place until it is done. Anywhere else,
such as in CI, it prints lines like these:

```text
✓   0.2s api  uploading · 5 layers
!   warn api  certificate expires soon  days=6
✓   0.2s api  deploy 1/2
✓   0.2s docs uploading · 5 layers
○        docs migrating · skipped: no database
!   warn docs certificate expires soon  days=6
✓   0.2s docs deploy 2/2
https://api.example.com
https://docs.example.com
```

The last two are what the command was run for. They go to stdout, and
everything else to stderr.

<br>

## Concepts

Everything goes through handles, which you pass around like any other value.

* A [`Scope`] is where something is reported to: the application, a task or a
  step. Functions take a `&Scope` and work for any of them. It can be cloned and
  sent to other threads and futures, and can't end what it belongs to.
* A **step** is a part of the work, and can have steps of its own. [`Scope::step`]
  starts a [`Step`], which is yours to end. [`Step::run`] does so with what a
  closure returns, and [`Step::run_async`] with a future. One which is dropped
  without being ended is cancelled, so use these where you return early with `?`.
* A **task** succeeds or fails by itself, and a **group** is a command and the
  tasks it is made of. [`Scope::parallel`] runs a task for each of many items. An
  application with a scheduler of its own starts and ends them by hand with
  [`Scope::group`], and a command which keeps running, such as a server, is a
  [`Watch`].
* **Feedback** is about the task or step of the scope it is given to:
  [`activity`][Scope::activity], [`progress`][Scope::progress],
  [`output`][Scope::output], [`note`][Scope::note], the [`program`][Scope::program]s
  it runs, [`warning`][Scope::warning], [`hint`][Scope::hint] and more.
* An **outcome** is how a step or task ended: ok, failed, skipped with a reason
  (see [`Step::skip`] and [`Scope::skip_task`]), or cancelled. [`Scope::result`]
  adds what came out of it in a few words.
* A **result** is what the command was run for, and goes to stdout through
  [`Scope::print`]: a [`List`], a [`Table`], a [`Diff`], or [`Data`] which is
  written as it is.
* A **diagnostic** is a finding about something the user can fix, such as that
  of a linter. See [`Diagnostic`].
* A **question** is for the user to answer: [`Scope::confirm`], [`Scope::input`] or
  [`Scope::secret`]. Other tasks go on behind it. Without a terminal, such as in CI,
  it fails and says what to do instead. [`Scope::interactive`] leaves the terminal
  to a program, such as an editor.

[`App`] ties it all together. It takes in logs, shows the error the program
ends with and picks the [exit code][`App`]. Any type of error will do, and
[`Errors`] is where you add hints and exit codes to yours.

The first Ctrl-C asks your code to stop, which it finds out from
[`Scope::interrupt`], and what then ends with an error is cancelled. The second one
ends the program, as does the first while your code [reads input
itself][Interactive::reads_input].

Logs, panics and Ctrl-C concern the whole process. Only
[`AppBuilder::start`] installs something for them, so call it once, from `main`.

No async runtime is needed, and any will do.

<br>

## Settings

An application picks its name and an [`Accent`] colour. The rest is up to the
person running it, through [`Flags`] and the environment:

| Flag | Variable | What it does |
|---|---|---|
| `--color <WHEN>` | `SHIP_COLOR` | Use colour: `auto`, `always` or `never`. |
| `--plain` | `SHIP_PLAIN` | Don't redraw anything, as outside of a terminal. |
| `--quiet`, `--verbose`, `--debug`, `--trace` | | Show less or more. |
| | `RUST_LOG` | Which logs to show, such as `debug,hyper=off`. |

`SHIP` is the name of the application. For colour the first of these which is
there decides:

1. The flag.
2. The variable of the application.
3. `NO_COLOR`.
4. `CLICOLOR_FORCE` or `FORCE_COLOR`.
5. Whether it is written to a terminal, other than one with `TERM=dumb`.

`RUST_LOG` wins over the flags for the logs it is about. The details are in
[`Flags`].

<br>

## Testing

Tests ask for what was described, and not for how it looks. A
[`Recorder`][testing::Recorder] is a [`Scope`] to give to your code, and returns
that once it is ended:

```rust
use std::io;

use fanfare::Scope;
use fanfare::testing::{Outcome, Recorder};

fn publish(scope: &Scope, is_public: bool) -> io::Result<()> {
    scope.step("publishing").run(|scope| {
        if !is_public {
            scope.step("uploading").skip("not public");
        }

        Ok(())
    })
}

let recorder = Recorder::new();
assert!(publish(&recorder, false).is_ok());
let described = recorder.end();

let step = described.task("publishing").step("uploading");
assert_eq!(step.outcome(), Outcome::Skipped("not public"));
```

Where the code asks a question, give the answer with
[`Recorder::answer`][testing::Recorder::answer].

<br>

## Features

These are enabled by default:

* `tracing01`: takes in what is logged through [`tracing`] 0.1.
* `log04`: takes in what is logged through [`log`] 0.4. Enables `tracing01`.

Leave them out with `default-features = false`. No logs are taken in then, the
crates they need aren't built, and everything else works the same.

These are not:

* `anyhow`: lets [`Errors`] find the context of an [`anyhow::Error`][anyhow].
  Enable it if you give errors of your own to its `context`, or their hints and
  exit codes are missed.
* `clap`: makes [`Flags`] a set of arguments which can be flattened into those of
  an application which uses [clap]. Without it, set the fields yourself.

<br>

## What to rely on

Semantic versioning covers the API, and not the look. Any release can change
what is shown in a terminal or written to stderr, so don't parse that, and don't
compare it in tests.

A program which reads the output of another should read its stdout. When that
isn't a terminal a [`List`] is one item on each line, a [`Diff`] is a patch which
`git apply` takes, and nothing is cut off to make it fit. A [`Table`] is still
laid out for people. There is no colour in any of it, unless that was asked for.
[`Data`] is written byte for byte, so its format is up to you.

[`Accent`]: https://docs.rs/fanfare/latest/fanfare/enum.Accent.html
[`App`]: https://docs.rs/fanfare/latest/fanfare/struct.App.html
[`AppBuilder::start`]: https://docs.rs/fanfare/latest/fanfare/struct.AppBuilder.html#method.start
[`Data`]: https://docs.rs/fanfare/latest/fanfare/struct.Data.html
[`Diagnostic`]: https://docs.rs/fanfare/latest/fanfare/struct.Diagnostic.html
[`Diff`]: https://docs.rs/fanfare/latest/fanfare/struct.Diff.html
[`Errors`]: https://docs.rs/fanfare/latest/fanfare/struct.Errors.html
[`Flags`]: https://docs.rs/fanfare/latest/fanfare/struct.Flags.html
[`List`]: https://docs.rs/fanfare/latest/fanfare/struct.List.html
[`Scope::confirm`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.confirm
[`Scope::group`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.group
[`Scope::input`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.input
[`Scope::interactive`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.interactive
[`Scope::interrupt`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.interrupt
[`Scope::parallel`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.parallel
[`Scope::print`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.print
[`Scope::result`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.result
[`Scope::secret`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.secret
[`Scope::skip_task`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.skip_task
[`Scope::step`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.step
[`Scope`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html
[`Step`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html
[`Table`]: https://docs.rs/fanfare/latest/fanfare/struct.Table.html
[`Watch`]: https://docs.rs/fanfare/latest/fanfare/struct.Watch.html
[anyhow]: https://docs.rs/anyhow/latest/anyhow/struct.Error.html
[clap]: https://docs.rs/clap
[examples]: https://github.com/udoprog/fanfare/tree/main/examples
[`log`]: https://docs.rs/log/0.4
[`tracing`]: https://docs.rs/tracing/0.1
[`Step::run`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html#method.run
[`Step::run_async`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html#method.run_async
[`Step::skip`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html#method.skip
[Interactive::reads_input]: https://docs.rs/fanfare/latest/fanfare/struct.Interactive.html#method.reads_input
[manual]: https://udoprog.github.io/fanfare/#/manual/
[Scope::activity]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.activity
[Scope::hint]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.hint
[Scope::note]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.note
[Scope::output]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.output
[Scope::program]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.program
[Scope::progress]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.progress
[Scope::warning]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.warning
[testing::Recorder]: https://docs.rs/fanfare/latest/fanfare/testing/struct.Recorder.html
[testing::Recorder::answer]: https://docs.rs/fanfare/latest/fanfare/testing/struct.Recorder.html#method.answer
