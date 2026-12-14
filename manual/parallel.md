# Many tasks at once

`Parallel` runs the same thing for many items, each as a [task](tasks.md) of one
group. Every item comes with the name of its task, and the closure is given the
`Scope` of that task along with the item:

```rust
use std::{fs, io};

use fanfare::{Error, Parallel};

fn check_all(services: &[&str]) -> Result<usize, Error> {
    let sizes = Parallel::new("check")
        .at_once(4)
        .run(services.iter().map(|name| (name, name)), |_, name| check(name))
        .into_result()?;

    Ok(sizes.iter().sum())
}

fn check(service: &str) -> io::Result<usize> {
    let manifest = fs::read_to_string(format!("services/{service}.toml"))?;
    fanfare::result(format_args!("{} lines", manifest.lines().count()));
    Ok(manifest.len())
}
```

This is the `deploy_all` example while it runs:

```text
▸   2.6s web     building 43/48
▸   0.4s billing uploading 10.8 MB/24.0 MB
▸   0.8s search  building 13/44
▸   0.3s mailer  building 6/20
⠦   2.6s ship deploy ━━━━━━────────────── 3/9 · 1 failed
```

And once it is over:

```text
✗  error api     cannot compile `api`: `cargo build --release` exited with 101
Hint: run `ship build api` to build it on its own
✗   7.8s ship deploy · 7 ok · 1 skipped · 1 failed
```

* As many tasks run at once as there are CPUs. Set `at_once` for work which mostly
  waits, such as downloads.
* One which fails doesn't stop the others. With `stop_on_failure` nothing new is
  started after that, and what runs is left to end.
* `run` uses threads, and returns once all tasks are over.

## What comes out of it

`into_result` is what most commands need: what every task returned, in the order
of the items, or an error if not all of them went well. It is a `fanfare::Error`
which says which tasks failed. Pass it on from the body of `App`, where it is not
shown again but still sets the exit code.

Go through the outcomes if you have to know how each of them went:

```rust
use std::{fs, io};

use fanfare::{Outcome, Parallel};

/// Returns which of the files are to be tried again.
fn remove_all<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let remove = Parallel::new("remove");
    let outcomes = remove.run(paths.iter().map(|p| (p, p)), |_, path| fs::remove_file(path));
    let mut again = Vec::new();

    for (path, outcome) in paths.iter().zip(outcomes) {
        match outcome {
            Outcome::Ok(()) => {}
            Outcome::Failed(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => again.push(*path),
        }
    }

    again
}
```

A task which was skipped is `Outcome::Ok`, since its body returned that.

## Async

`run_async` takes a closure which returns a future. They are all polled in place,
with any runtime and on the thread of whoever awaits it:

```rust
use std::io;

use fanfare::{Error, Parallel};

async fn fetch_all(urls: Vec<String>) -> Result<Vec<usize>, Error> {
    Parallel::new("fetch")
        .at_once(32)
        .run_async(urls.into_iter().map(|url| (url.clone(), url)), |_, url| fetch(url))
        .await
        .into_result()
}

async fn fetch(url: String) -> io::Result<usize> {
    fanfare::activity(&url);
    Ok(url.len())
}
```

Since they share a thread, a future which blocks keeps all the others from going
on.

## Ctrl-C

At the first Ctrl-C, `Parallel` starts nothing new. What already runs goes on until
it is done, unless it looks at `Interrupt` and stops early by returning an error:

```rust
use std::io;
use std::time::Duration;

use fanfare::Interrupt;

fn wait_until(mut is_ready: impl FnMut() -> bool) -> io::Result<()> {
    let interrupt = Interrupt::current();

    while !is_ready() {
        // Waits for a second, or until Ctrl-C.
        if interrupt.wait_timeout(Duration::from_secs(1)) {
            return Err(io::Error::other("interrupted"));
        }
    }

    Ok(())
}
```

In a future, wait for the interrupt next to the work:

```rust
use std::io;

use fanfare::Interrupt;

async fn stop_early(work: impl Future<Output = io::Result<()>>) -> io::Result<()> {
    let interrupt = Interrupt::current();

    tokio::select! {
        result = work => result,
        () = interrupt.wait_async() => Err(io::Error::other("interrupted")),
    }
}
```

Any error will do. What ends with one after Ctrl-C is cancelled and didn't fail, so
the error isn't shown. That includes the one of a program, which a terminal
interrupts as well. Run the application with `--verbose` to see them.

This is `deploy_all` after Ctrl-C. One task had failed before that, and still has:

```console
■   0.3s search  deploy · cancelled in building
■   2.1s status  deploy · cancelled in switching traffic
■   2.1s billing deploy · cancelled in uploading
■   2.1s web     deploy · cancelled in building
✗  error api     cannot compile `api`: `cargo build --release` exited with 101
Hint: run `ship build api` to build it on its own
✗   2.1s ship deploy · 1 skipped · 1 failed · 4 cancelled · 3 not started
```

Threads and futures which you spawn yourself have to be
[wrapped](tasks.md#threads-and-spawned-futures), or `Interrupt::current` is one
which is never set.

To stop a group for a reason of your own, give it an `Interrupt` with
`Parallel::interrupt` and set that. It stops the group and what is inside of it,
and nothing around it.

## A scheduler of your own

If `Parallel` doesn't fit, such as when tasks depend on each other, start and end
them by hand. The group is told how many there will be, if that is known:

```rust
use std::io;
use std::process::{Child, Command, Stdio};

use fanfare::{Group, Interrupt, Task};

fn run_jobs(jobs: &[&str]) -> io::Result<()> {
    let interrupt = Interrupt::current();
    let group = Group::start("ci", jobs.len());
    let mut running = Vec::<(Task, Child)>::new();

    for job in jobs {
        let task = group.task(job);

        let child = Command::new("make")
            .arg(job)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();

        match child {
            Ok(child) => running.push((task, child)),
            Err(error) => task.fail_with(&error),
        }
    }

    for (task, child) in running {
        let output = child.wait_with_output()?;
        task.output(&output.stderr);

        if output.status.success() {
            task.ok();
        } else if interrupt.is_set() {
            // Cancelled, since it wasn't ended.
            drop(task);
        } else {
            task.result(output.status);
            task.fail();
        }
    }

    Ok(())
}
```

* A task which is dropped before it was ended is cancelled, and so are those which
  still run when the group is dropped.
* `fail_with` tells the user about an error, and cancels the task instead after
  Ctrl-C. `fail` is for a failure which was already told, such as by the output of
  a program, and always means that it failed.
* A task has the same functions for [feedback](feedback.md) as there are outside
  of it. `Task::run` makes it the current one for a piece of code, so that
  `fanfare::step` and the like are about it.
* If the time is known better than from when the task was started and ended here,
  say so with `took`.

A scheduler which waits for events can turn Ctrl-C into one of them, with a thread
which calls `Interrupt::wait`. The docs of [`Interrupt`] have an example.

[`Interrupt`]: https://docs.rs/fanfare/latest/fanfare/struct.Interrupt.html
