# Groups, tasks and steps

A **step** is a part of the work. A **task** is a unit which succeeds or fails by
itself, and a **group** is a command with the tasks it is made of. Most
applications start out with only steps:

```rust
use std::{fs, io};

use fanfare::Scope;

fn release(scope: &Scope, key: Option<&str>) -> io::Result<()> {
    scope.step("packaging").run(package)?;

    let Some(key) = key else {
        scope.step("signing").skip("no key");
        return Ok(());
    };

    scope.step("signing").run(|_| fs::write("dist/ship.key", key))
}

fn package(scope: &Scope) -> io::Result<()> {
    fs::create_dir_all("dist")?;
    let size = fs::copy("target/release/ship", "dist/ship")?;
    scope.result(fanfare::bytes(size));
    Ok(())
}
```

`run` returns what its closure does, so it can be wrapped around code you already
have. Name a step by what it does, such as `fetching` or `cargo build`.

This is what the steps of the `deploy` example look like. `building › compiling`
is a step in a step:

```text
✓   0.4s reading manifests · 3 changed
✓   2.8s building › compiling · 8 crates
✓   0.6s building › packing · 48.2 MB
✓   3.4s building
✓   1.5s uploading › assets · 5 files
✓   2.4s uploading › image · 48.2 MB
✓   2.4s uploading
○        migrating · skipped: the schema is up to date
```

## Where a step belongs

A step is a part of what its [scope](getting-started.md#handles) belongs to. Start it
from the scope of a step, and it is a step in that step:

* From the scope of the `App`, a step is a task of its own. The outermost step of a
  small application therefore is its only task.
* With several tasks, such as one for each repository, use
  [`Parallel`](parallel.md). It starts a group with a task for each item.
* A group which is started from the scope of a task or step is a part of that. Its
  tasks are shown like steps, and what it is a part of counts them.

A quick step with nothing to say has no line of its own, unless the application
is run with `--verbose`. It is fine to have many of them.

## Ending

`scope.step` gives you a [`Step`], which is yours to end. A [`Task`] ends in the same
ways:

| | Ends it as |
|---|---|
| `run`, `run_async` | what the function or future returns, and returns that |
| `end` | what a `Result` says, and returns that |
| `ok` | ok |
| `skip` | skipped, with a reason |
| `fail_with` | failed with an error, or cancelled after Ctrl-C |
| `fail` | failed, for a reason which was already told |
| dropping it | cancelled |

Use `run` wherever something can fail. With a step which is ended by hand, a `?`
returns before it gets to that. The step is dropped and shown as cancelled, and what
went wrong isn't shown with it.

What is still running in a step or task when it ends is cancelled.

## Outcomes

| Outcome | When |
|---|---|
| **ok** | It went well. |
| **failed** | It ended with an error. |
| **skipped** | There was no need for it, and the application said why. |
| **cancelled** | It ended before it was done: with an error after Ctrl-C, or it was dropped, such as by a panic or with its future. |
| **not started** | Only for the tasks of a group: the run stopped before it was their turn. |

A step which fails doesn't fail what it is a part of. That is up to whether you
pass on the error with `?`:

```rust
use std::{fs, io};

use fanfare::Scope;

fn clean(scope: &Scope) -> io::Result<()> {
    // It is told that this failed, and the rest goes on.
    _ = scope.step("removing cache").run(|_| fs::remove_dir_all("cache"));

    scope.step("removing output").run(|_| fs::remove_dir_all("dist"))
}
```

## Skipping

Say so when something isn't needed, rather than leaving it out. Whoever reads the
output then knows that it wasn't forgotten.

* `Step::skip` is for a step, as in the first example. Call it instead of `run`.
* `Scope::skip_task` is for the task the scope is in, however deep in its steps.
  It ends nothing, so return as usual after it.

```rust
use std::{fs, io};

use fanfare::Scope;

fn deploy(scope: &Scope, service: &str) -> io::Result<()> {
    let manifest = fs::read_to_string(format!("services/{service}.toml"))?;

    if manifest.contains("frozen = true") {
        scope.skip_task("frozen");
        return Ok(());
    }

    scope
        .step("uploading")
        .run(|_| fs::write("/srv/manifest.toml", manifest))
}
```

A task where every step was skipped counts as skipped too, with their reasons. If
it did something worth telling anyway, give it a [result](feedback.md#a-short-result).

## Futures

`run_async` takes a function which returns a future, and is otherwise the same. The
function is given a `Scope` rather than a `&Scope`, which the future can keep:

```rust
use std::io;

use fanfare::Scope;

async fn fetch_all(scope: Scope) -> io::Result<()> {
    for name in ["api", "web"] {
        let step = scope.step(format!("fetching {name}"));
        step.run_async(fetch).await?;
    }

    Ok(())
}

async fn fetch(scope: Scope) -> io::Result<()> {
    scope.result("up to date");
    Ok(())
}
```

The step is cancelled if the future is dropped before it is done, such as by
`tokio::select!`.

## Threads and spawned futures

A scope works from any thread. One which is scoped can borrow it:

```rust
use std::{fs, io, thread};

use fanfare::Scope;

fn upload(scope: &Scope) -> io::Result<()> {
    thread::scope(|threads| {
        let assets = threads.spawn(|| {
            let step = scope.step("assets");
            step.run(|_| fs::copy("site.css", "/srv/site.css"))
        });

        let step = scope.step("image");
        let image = step.run(|_| fs::copy("image.tar", "/srv/image.tar"));

        assets
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("uploading assets panicked")))
            .and(image)
            .map(drop)
    })
}
```

Anything which outlives the function is given a clone, which is cheap and reports to
the same place:

```rust
use fanfare::Scope;
use tokio::task::JoinHandle;

fn refresh(scope: &Scope) -> JoinHandle<()> {
    let scope = scope.clone();

    tokio::spawn(async move {
        scope.activity("refreshing the index");
    })
}
```

A clone doesn't keep a step running. Once that has ended, what is reported to it is
ignored, so wait for the thread or future first if that matters. A step can also be
moved to another thread and ended there.

[`Step`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html
[`Task`]: https://docs.rs/fanfare/latest/fanfare/struct.Task.html
