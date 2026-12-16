# Long-running commands

Some commands run until they are told to stop, such as a server which builds a site
again whenever a file changes. Such a command is a `Watch`, and what it does each
time is a build:

```rust
use std::sync::mpsc::Receiver;
use std::time::Duration;
use std::{fs, io};

use fanfare::Scope;

fn serve(scope: &Scope, changes: &Receiver<String>) -> io::Result<()> {
    scope.watch("serve").run(|watch| {
        watch.build("build").run(build)?;
        watch.serving("http://127.0.0.1:8080");
        watch.waiting();
        let interrupt = watch.interrupt();

        while !interrupt.is_set() {
            if let Ok(path) = changes.recv_timeout(Duration::from_millis(100)) {
                // The build says why it failed, and there is another one to come.
                _ = watch
                    .rebuild("build", format_args!("{path} changed"))
                    .run(build);
            }
        }

        Ok(())
    })
}

fn build(scope: &Scope) -> io::Result<()> {
    let step = scope.step("rendering");
    step.run(|_| fs::write("dist/index.html", "<h1>Docs</h1>"))
}
```

This only describes it. Watching files, serving them and waiting are up to you. The
closure is given the `Watch`, which can be used as a `&Scope` too.

In a terminal there is a last line which stays, and says where it can be reached and
what it is doing:

```text
●   2.5s quill serve · http://127.0.0.1:8080 · waiting for changes
```

This is the `serve` example as plain output:

```text
✓   1.4s build · 48 pages
●        quill serve · http://127.0.0.1:8080 · waiting for changes
         forwarding /search to http://127.0.0.1:7700
         watching docs, quill.toml
✓   0.2s build · 1 page · docs/install.md changed
✗   0.3s build › rendering · cannot render `docs/tasks.md`
   cause there is no theme named `slate`
Hint: run `quill themes` to list them
✗   0.5s build · failed · quill.toml changed
●        quill serve · http://127.0.0.1:8080 · serving the last good build
✓   1.4s build · 48 pages · quill.toml changed
```

## Builds

* `build` is for the first one, and `rebuild` for any other, with what it is because
  of. Both give a [step](tasks.md#ending) to `run`.
* A build which fails doesn't fail the command. Leave its error at that, as above,
  unless it makes no sense to go on. The first build is one where it often doesn't.
* If it turns out that there is nothing to build, `skip` it with the reason.
* The steps in a build are only shown while it runs, or if they fail. With
  `--verbose` all of them are.

Call `serving` once for each address, as soon as it can be reached, and `waiting`
once it looks for changes. A command which builds but doesn't serve only calls
`waiting`, and one which serves what it built once only calls `serving`. The last
line of that one has the address, and nothing about waiting. A `rebuild` says that
it waits for changes too.

## What it watches and forwards

```rust
use fanfare::Watch;

fn up(watch: &Watch) {
    watch.serving("http://127.0.0.1:8080");
    watch.forwarding("/api", "http://localhost:3000/api");
    watch.watching(["docs", "quill.toml"]);
    watch.waiting();
}
```

Call `forwarding` once for each route which is passed on to somewhere else, such as by
a proxy, and `watching` with the files and directories it looks for changes in. What
is added by a later call comes on top of what was said before.

These go below the line which says that it is up, the routes first and then the paths.
In a terminal they stay there, and in plain output each is written once. No more than
8 paths are named, and the rest are counted, as in `and 4 more`. Fewer are named if
the terminal is narrow.

Neither says that it is up, so call `serving` or `waiting` as well. `--quiet` leaves
them out wherever it leaves out the line they are below.

## The end

Ctrl-C is how such a command is meant to end. Return `Ok` after it, and the exit code
is 0. Ending with an error after Ctrl-C is shown in the same way, but the exit code is
then 130:

```console
✓   5.0s quill serve · 2 builds
```

A `Watch` is always a task of its own, even if it is started in another one. It is
cancelled if it is dropped without being ended.
