# Errors

A step or task fails with the error its `run` is given, and the same error is then
returned to you. Any type will do: your own, `io::Error`, `Box<dyn Error>`, or
that of `anyhow`.

An error is taken apart into what went wrong, why, and what the user can do about
it. This is one from the `deploy_all` example, where the program which failed also
[printed](feedback.md#what-programs-print) something:

```text
✗   1.8s api     building · cannot compile `api`
   cause api     `cargo build --release` exited with 101
```

* The causes are what `Error::source` gives. One which only repeats the end of the
  message before it is left out.
* An error is told once, where it happened. Pass it on with `?`, and what it goes
  through fails without saying it again. If context was added on the way, only
  that is new, so only that is told.
* With many tasks, why each of them failed is repeated at the end, where it is easy
  to find.

Don't print errors yourself, and don't turn them into warnings. What matters is
that they reach the `App`, which also decides the [exit
code](getting-started.md#the-exit-code).

## Adding context

Any library for errors will do. With `anyhow`:

```rust
use std::fs;

use anyhow::{Context, Result};
use fanfare::Scope;

fn read_port(scope: &Scope, path: &str) -> Result<u16> {
    scope.step("reading settings").run(|_| {
        let port = fs::read_to_string(path).with_context(|| format!("cannot read `{path}`"))?;
        port.trim().parse::<u16>().context("the port is not a number")
    })
}
```

Write messages so that they make sense on their own, and leave the cause out of
them. It has a line of its own.

The first line of a message is what it says. Anything after a line break, such as
the source an error is about, is shown below it as it is.

## Hints

What the user can do about an error is kept apart from the error itself. `Errors`
has a function for each type of error you know something about, and is given to the
`App`:

```rust
use std::io;
use std::process::ExitCode;

use fanfare::{App, Errors};

fn errors() -> Errors {
    Errors::new().on(|error: &io::Error, report| {
        if error.kind() == io::ErrorKind::PermissionDenied {
            report.hint("check the permissions of the file");
        }
    })
}

fn main() -> ExitCode {
    let app = App::builder("ship").errors(errors()).start();

    app.run(|scope| scope.step("cleaning").run(|_| io::Result::Ok(())))
}
```

The function is called for the error and for each of its causes of that type, no
matter which step failed with it. Types of your own can say more. These are built
with [`because`]:

```rust
use std::io;

use because::Context;
use fanfare::Errors;

#[derive(because::Error)]
struct Error {
    message: Message,
    source: Option<Box<Source>>,
}

#[derive(because::Message)]
enum Message {
    #[message("cannot run `{program}`")]
    Running { program: String },
}

#[derive(Debug, because::Source)]
enum Source {
    Io(io::Error),
}

fn errors() -> Errors {
    Errors::new().on(|error: &Error, report| match &error.message {
        Message::Running { program } => {
            report.hint(format!("make sure `{program}` is installed"));
        }
    })
}

fn run(program: &str) -> Result<(), Error> {
    let program = program.to_owned();

    std::process::Command::new(&program)
        .output()
        .context(Message::Running { program })?;

    Ok(())
}
```

If what to do is only known where the error happens, call
[`Scope::hint`](feedback.md#warnings-and-hints) there instead.

### Context of anyhow

An error of yours which was turned into an `anyhow::Error` is found like any other.
If you give one to its `context`, enable the `anyhow` feature of fanfare. Without
it the message is shown, but your function isn't called:

```sh
cargo add fanfare --features anyhow
```

The docs of [`Errors::on`] say what can't be found even so.

## Exit codes

An application which ends with an error has the exit code 1. Pick another one for a
type of error in the same place as its hints:

```rust
use std::num::ParseIntError;

use fanfare::Errors;

fn errors() -> Errors {
    Errors::new().on(|_: &ParseIntError, report| report.exit_with(2))
}
```

If several causes pick one, the innermost decides. After Ctrl-C it is always 130.

## Errors the user has already seen

Sometimes everything there is to say was already shown, such as by the tests of a
project which printed what failed. Call `report.already_shown()` for that type of
error. It still fails the step, the task and the run, but only its hints are shown.

[`because`]: https://docs.rs/because
[`Errors::on`]: https://docs.rs/fanfare/latest/fanfare/struct.Errors.html#method.on
