# Groups, tasks and steps

A **step** is a part of the work. A **task** is a unit which succeeds or fails by
itself, and a **group** is a command with the tasks it is made of. Most
applications start out with only steps:

```rust
use std::{fs, io};

fn release(key: Option<&str>) -> io::Result<()> {
    fanfare::step("release", || {
        fanfare::step("packaging", || {
            fs::create_dir_all("dist")?;
            fs::copy("target/release/ship", "dist/ship")
        })?;

        let Some(key) = key else {
            fanfare::skip("signing", "no key");
            return Ok(());
        };

        fanfare::step("signing", || fs::write("dist/ship.key", key))
    })
}
```

A step returns what its closure does, so it can be wrapped around code you
already have. Name it by what it does, such as `fetching` or `cargo build`.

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

A step is a part of whatever is running where it is started, however deep in your
code that is. There is nothing to pass around.

* Outside of a task, a step is a task of its own. The outermost step of a small
  application therefore is its only task.
* With several tasks, such as one for each repository, use
  [`Parallel`](parallel.md). It starts a group with a task for each item.
* A group which is started in a task or step is a part of that. Its tasks are
  shown like steps, and what it is a part of counts them.

A quick step with nothing to say has no line of its own, unless the application
is run with `--verbose`. It is fine to have many of them.

## Outcomes

| Outcome | When |
|---|---|
| **ok** | The closure returned `Ok`. |
| **failed** | It returned an error. |
| **skipped** | There was no need for it, and the application said why. |
| **cancelled** | It ended before it was done: it returned an error after Ctrl-C, panicked, or its future was dropped. |
| **not started** | Only for the tasks of a group: the run stopped before it was their turn. |

A step which fails doesn't fail what it is a part of. That is up to whether you
pass on the error with `?`:

```rust
use std::{fs, io};

fn clean() -> io::Result<()> {
    fanfare::step("cleaning", || {
        // It is told that this failed, and the rest goes on.
        _ = fanfare::step("removing cache", || fs::remove_dir_all("cache"));

        fanfare::step("removing output", || fs::remove_dir_all("dist"))
    })
}
```

## Skipping

Say so when something isn't needed, rather than leaving it out. Whoever reads the
output then knows that it wasn't forgotten.

* `fanfare::skip` is for a step, as in the first example. It is called instead of
  running the step.
* `fanfare::skip_task` is for the task it is called in, however deep in its steps.
  It ends nothing, so return as usual after it.

```rust
use std::{fs, io};

fn deploy(service: &str) -> io::Result<()> {
    let manifest = fs::read_to_string(format!("services/{service}.toml"))?;

    if manifest.contains("frozen = true") {
        fanfare::skip_task("frozen");
        return Ok(());
    }

    fanfare::step("uploading", || fs::write("/srv/manifest.toml", manifest))
}
```

A task where every step was skipped counts as skipped too, with their reasons. If
it did something worth telling anyway, give it a [result](feedback.md#a-short-result).

## Futures

`step_async` takes a future rather than a closure, and is otherwise the same. It
starts when it is first polled:

```rust
use std::io;

async fn fetch(name: &str) -> io::Result<()> {
    fanfare::step_async(format!("fetching {name}"), async {
        fanfare::result("up to date");
        Ok(())
    })
    .await
}
```

## Threads and spawned futures

A new thread isn't a part of anything, and neither is a future which is handed to
a runtime. What they say would be lost, or shown outside of the task. Wrap them
in `inherit` and `inherit_async` to bring along where they come from:

```rust
use std::{fs, io, thread};

fn upload() -> io::Result<()> {
    fanfare::step("uploading", || {
        thread::scope(|scope| {
            let assets = scope.spawn(fanfare::inherit(|| {
                fanfare::step("assets", || fs::copy("site.css", "/srv/site.css"))
            }));

            let image = fanfare::step("image", || fs::copy("image.tar", "/srv/image.tar"));

            assets
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("uploading assets panicked")))
                .and(image)
                .map(drop)
        })
    })
}
```

```rust
use tokio::task::JoinHandle;

fn refresh() -> JoinHandle<()> {
    tokio::spawn(fanfare::inherit_async(async {
        fanfare::activity("refreshing the index");
    }))
}
```

This is also how they learn of [Ctrl-C](parallel.md#ctrl-c). `Parallel` does all
of this by itself.

## By hand

Some steps don't begin and end with a piece of your code, such as those of
another program which tells about them. [`Step::start`] gives you a step to end
yourself:

```rust
use fanfare::Step;

fn run_tests() {
    let step = Step::start("unit");
    step.progress(120, 120);
    step.result("120 tests");
    step.ok();
}
```

It is cancelled if it is dropped before it was ended. Starting it doesn't make it
the current one, so a `fanfare::step` after it isn't a part of it: use its `step`
method or `Step::run` for that. Tasks have the same, see [A scheduler of your
own](parallel.md#a-scheduler-of-your-own).

[`Step::start`]: https://docs.rs/fanfare/latest/fanfare/struct.Step.html
