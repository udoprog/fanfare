# Your first application

Add fanfare to your project:

```sh
cargo add fanfare
```

This is a whole application, which pretends to deploy something:

```rust
use std::io;
use std::process::ExitCode;
use std::time::Duration;

use fanfare::{App, Scope};

const LAYERS: usize = 5;

fn main() -> ExitCode {
    let app = App::builder("ship").start();
    app.run(|scope| scope.step("deploy web").run(deploy))
}

fn deploy(scope: &Scope) -> io::Result<()> {
    scope.step("uploading").run(upload)?;
    scope.step("migrating").skip("no database");
    scope.result("https://web.example.com");
    Ok(())
}

fn upload(scope: &Scope) -> io::Result<()> {
    for layer in 0..LAYERS {
        scope.progress(layer, LAYERS);
        work(scope);
    }

    scope.result(format_args!("{LAYERS} layers"));
    Ok(())
}

/// Stands in for the actual work.
fn work(scope: &Scope) {
    scope.interrupt().wait_timeout(Duration::from_millis(300));
}
```

In a terminal, what is running is redrawn in place:

```text
▸   0.9s uploading 3/5
⠏   0.9s ship deploy web
```

When the output goes to a file or the log of a CI job, only lines which stay are
printed. The same run is then:

```text
✓   1.5s uploading · 5 layers
○        migrating · skipped: no database
✓   1.5s ship deploy web · https://web.example.com
```

## What App does

[`App`] takes care of a run from setup to exit code, and goes in `main`.
`App::builder` names it after your program, since the name is shown and is also
what its [environment variables](settings.md) start with. `start` sets it up, and
`run` runs the rest of your program and ends it.

* What is described while it runs is shown on stderr, together with what is
  [logged](logs.md). [Results](results.md) go to stdout once the task they were
  printed in is over, and those outside of any task at the end.
* The error it ends with is shown, unless a task already failed with it. Any
  type of error will do.
* However the run ends, a panic included, nothing which was being drawn is left
  on the terminal.

Parse arguments before it is started, so that `--help` and the like don't start a
run. While it runs, leave stdout and stderr to it. What you write with `println!`
or `eprintln!` ends up in the middle of what is drawn.

## Handles

Everything is reported through a handle. Your code makes them, passes them on like
any other value, and ends them. There are two kinds.

An **owner** stands for something which is running: the `App`, a
[`Task` or `Step`](tasks.md), or a [`Watch`](watching.md). Whoever has it decides how
it ends. Ending it consumes it and it can't be cloned, so nothing ends twice.

A **[`Scope`]** is where something is reported to. Every owner has one, and can be
used as a `&Scope`. So a function which takes a `&Scope` works for any of them, as
`deploy` and `upload` do above:

* It can report things, and start steps and tasks below it.
* It can't end what it belongs to.
* It can be cloned and sent anywhere, such as to [another
  thread](tasks.md#threads-and-spawned-futures).

Once what a scope belongs to is over, what is reported through it is ignored, and a
[question](questions.md) fails.

### Ending by hand, or with run

Nothing has to be a closure. Start something, report to it, and end it:

```rust
use std::io;
use std::process::ExitCode;

use fanfare::{App, Scope};

fn main() -> ExitCode {
    let app = App::builder("ship").start();
    let result = deploy(&app);
    app.end(result)
}

fn deploy(scope: &Scope) -> io::Result<()> {
    let step = scope.step("uploading");
    step.result("5 layers");
    step.ok();

    scope.step("migrating").skip("no database");
    Ok(())
}
```

An owner which is dropped without being ended is cancelled. That is right if a
panic or a dropped future is the reason, but not if it is a `?`: the step is
then shown as cancelled, although it failed.

`run` is there for that. It gives the scope to a function, and ends the step by what
that returns, so use it for anything which can fail:

```rust
use std::{fs, io};

use fanfare::Scope;

fn configure(scope: &Scope) -> io::Result<()> {
    scope.step("configuring").run(|scope| {
        let settings = fs::read_to_string("ship.toml")?;
        scope.result(format_args!("{} lines", settings.lines().count()));
        fs::write("/srv/ship.toml", settings)
    })
}
```

Name the scope of the closure the same as the one outside, as here. It is easy to
use the outer one by mistake otherwise, which compiles and reports to the wrong
place.

The `App` works the same way: `app.run` also catches a panic, while one which is
only dropped puts the terminal in order and shows no error.

## The exit code

| The `App` | Exit code |
|---|---|
| ends with `Ok` | 0 |
| ends with `Ok` and an `ExitCode` | that one |
| ends with an error | 1, or [the one you picked](errors.md#exit-codes) for that type of error |
| ends with an error after Ctrl-C | 130 |
| panics in `run` | 101 |

## Ctrl-C

The first Ctrl-C only asks your application to stop, and the second one ends it
right away. The first one does so too while your application says that
it [reads input itself](questions.md#input-you-read-yourself). Your code finds out
from `scope.interrupt()`, and stops early by returning an error. The example above
goes on regardless, so see [Many tasks at once](parallel.md#ctrl-c) for how to do
better.

## Async

There is no async runtime in fanfare, and any will do. If `main` is already run
by one, use `run_async`:

```rust
use std::io;
use std::process::ExitCode;

use fanfare::{App, Scope};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    App::builder("ship").start().run_async(deploy).await
}

async fn deploy(scope: Scope) -> io::Result<()> {
    scope.step("uploading").run_async(upload).await
}

async fn upload(scope: Scope) -> io::Result<()> {
    scope.result("5 layers");
    Ok(())
}
```

An async function is given a `Scope` of its own rather than a `&Scope`, so that its
future can be spawned. If `main` isn't async, start the runtime in the body of `run`.

## What start installs

Some things exist only once in a process, and need to be taken over for the
terminal to stay in order. `start` installs them, and nothing else in fanfare does:

| What | What it does |
|---|---|
| A `tracing` subscriber and a `log` logger | Take in [logs](logs.md). If there already is one, it stays. They are not installed if you [bring your own](logs.md#a-subscriber-of-your-own), nor without the [features](logs.md#turning-it-off) for them. |
| A panic hook | Has what is drawn make way for the message, and then calls the hook there was before. |
| A Ctrl-C handler | Asks the application to stop, see above. If there already is one, it stays, and Ctrl-C is up to you. |

So start one `App` for each process, in `main`. A library takes a `&Scope` and
leaves that to the application. Once the app is over they let go of it: logs are
dropped, a panic is printed as usual, and Ctrl-C ends the program.

## More examples

The [examples] are small applications which only pretend to do something, so they
are safe to run. Most of the output in this manual is theirs:

```sh
git clone https://github.com/udoprog/fanfare
cd fanfare
cargo run --all-features --example deploy_all
```

[`App`]: https://docs.rs/fanfare/latest/fanfare/struct.App.html
[`Scope`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html
[examples]: ../examples
