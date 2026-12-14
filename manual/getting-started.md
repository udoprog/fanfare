# Your first application

Until there is a release, add fanfare from its repository:

```sh
cargo add fanfare --git https://github.com/udoprog/fanfare
```

This is a whole application, which pretends to deploy something:

```rust
use std::io;
use std::process::ExitCode;
use std::time::Duration;

use fanfare::{App, Interrupt};

const LAYERS: usize = 5;

fn main() -> ExitCode {
    App::new("ship").run(|| fanfare::step("deploy web", deploy))
}

fn deploy() -> io::Result<()> {
    fanfare::step("uploading", upload)?;
    fanfare::skip("migrating", "no database");
    fanfare::result("https://web.example.com");
    Ok(())
}

fn upload() -> io::Result<()> {
    for layer in 0..LAYERS {
        fanfare::progress(layer, LAYERS);
        work();
    }

    fanfare::result(format_args!("{LAYERS} layers"));
    Ok(())
}

/// Stands in for the actual work.
fn work() {
    Interrupt::current().wait_timeout(Duration::from_millis(300));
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

[`App`] takes care of a run from setup to exit code, and goes in `main`. Name it
after your program, since the name is shown and is also what its [environment
variables](settings.md) start with.

* What is described in the body is shown on stderr, together with what is
  [logged](logs.md). [Results](results.md) go to stdout once everything else is
  over.
* The error the body returns is shown, unless a task already failed with it. Any
  type of error will do.
* However the run ends, a panic included, nothing which was being drawn is left
  on the terminal.

Call it once. Parse arguments before it, so that `--help` and the like don't
start a run.

Functions such as `fanfare::step` do nothing but run your code when there is no
`App`. A library can use them without asking anything of the programs it is used
in.

While it runs, leave stdout and stderr to it. What you write with `println!` or
`eprintln!` ends up in the middle of what is drawn.

## The exit code

| The body | Exit code |
|---|---|
| returns `Ok` | 0 |
| returns `Ok` with an `ExitCode` | that one |
| returns an error | 1, or [the one you picked](errors.md#exit-codes) for that type of error |
| returns an error after Ctrl-C | 130 |
| panics | 101 |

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
    App::new("ship").run_async(deploy()).await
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
[examples]: ../examples
