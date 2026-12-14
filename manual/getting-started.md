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
  [logged](logs.md). [Results](results.md) go to stdout once everything else is
  over.
* The error it ends with is shown, unless a task already failed with it. Any
  type of error will do.
* However the run ends, a panic included, nothing which was being drawn is left
  on the terminal.

Start it once. Parse arguments before that, so that `--help` and the like don't
start a run.

`run` is a convenience. You can also keep the `App`, report to it, and end it
yourself:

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
    scope.step("uploading").ok();
    scope.step("migrating").skip("no database");
    Ok(())
}
```

`&app` is a [`Scope`], which is where something is reported to. A clone of it can be
kept for longer than the `App`: what is reported through it then is ignored, and a
question fails. An `App` which is dropped without being ended cancels what is
running and puts the terminal in order, but shows no error.

Functions such as `fanfare::step` do nothing but run your code when there is no
`App`. A library can use them without asking anything of the programs it is used
in.

While it runs, leave stdout and stderr to it. What you write with `println!` or
`eprintln!` ends up in the middle of what is drawn.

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
right away. Your code finds out from `Interrupt`, and stops early by returning an
error. The example above goes on regardless, so see [Many tasks at
once](parallel.md#ctrl-c) for how to do better.

## Async

There is no async runtime in fanfare, and any will do. If `main` is already run
by one, use `run_async`:

```rust
use std::io;
use std::process::ExitCode;

use fanfare::App;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    App::builder("ship").start().run_async(|_| deploy()).await
}

async fn deploy() -> io::Result<()> {
    fanfare::step_async("uploading", async {
        fanfare::result("5 layers");
        Ok(())
    })
    .await
}
```

Otherwise start the runtime in the body of `run`.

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
