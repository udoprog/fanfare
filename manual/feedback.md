# Feedback

Feedback is what a task or step has to say while it runs. It is given to its
[scope](getting-started.md#handles):

```rust
use std::{fs, io};

use fanfare::Scope;

fn pack(scope: &Scope, files: &[&str]) -> io::Result<()> {
    scope.step("packing").run(|scope| {
        let mut size = 0;

        for (n, name) in files.iter().enumerate() {
            scope.progress(n, files.len());
            scope.activity(name);
            size += fs::copy(name, format!("dist/{name}"))?;
        }

        scope.result(fanfare::bytes(size));
        Ok(())
    })
}
```

| Method | Says | Is kept |
|---|---|---|
| `activity` | what it is on right now | no |
| `progress`, `progress_bytes` | how far it has come | no |
| `clear_activity`, `clear_progress` | that either no longer applies | no |
| `result` | what came out of it | yes |
| `note` | what is worth knowing, though nothing is wrong | yes |
| `warning` | that something isn't right, though it goes on | yes |
| `hint` | what the user can do about how it ends | yes |
| `output` | what a program printed | if it fails |
| `program` | a [program](#programs) which it runs | if it fails |

What isn't kept is only seen in a terminal while it runs:

```text
▸   0.3s uploading › image 7.2 MB/48.2 MB
▸   0.3s uploading › assets 1/5 · css/site.css
⠙   4.1s ship deploy web
```

## Progress

Progress is how much is *done*, so start from zero. The total can be left out with
`None` if it isn't known. Call it as often as you like, such as for every chunk of
a download, since the screen is only redrawn now and then.

What was said stays until it is replaced or the step is over. If a part which can't
be counted follows one which can, such as unpacking after a download, take the
progress back with `clear_progress`, which covers both items and bytes.
`clear_activity` does the same for what it is on:

```rust
use fanfare::Scope;

fn install(scope: &Scope, size: u64) {
    scope.activity("tools.tar.gz");
    scope.progress_bytes(size, size);

    scope.clear_activity();
    scope.clear_progress();
}
```

A task which runs other tasks needs no progress. They are counted for you.

## A short result

The result is a few words such as `3 files changed`, and not what the command was
run for. That is [another thing](results.md), and goes to stdout. The last one
given counts. Use `fanfare::bytes` for a size, which then looks the same as in
progress:

```text
✓   0.6s building › packing · 48.2 MB
```

## Notes

Some things are worth seeing even when everything goes well, such as where it logged
in, each file which was linked, or the command which would fix what was found. Say
those with a note, as many as there are:

```rust
use fanfare::Scope;

fn link(scope: &Scope, host: &str, files: &[&str]) {
    scope.note(format_args!("logging into {host}"));

    for file in files {
        scope.note(format_args!("target/{file} -> /usr/bin/{file}"));
    }
}
```

A note is shown right away with the word `note`, and stays, also in [plain
output](settings.md#live-and-plain). It is left out with `-q`. One which runs over
several lines keeps them.

A note is for what nothing else fits:

* What came out of the task or step, in a few words, is its
  [result](#a-short-result). There is only one of those.
* If something isn't right, it is a [warning](#warnings-and-hints).
* What a program printed is [output](#what-programs-print), which is only shown if
  the step fails.
* What is mostly of interest when looking into a problem, or what a dependency has
  to say, is a [log](logs.md).

## Warnings and hints

A warning is shown right away. If there is something the user can do about it, say
so with a hint of its own:

```rust
use fanfare::Scope;

fn check_login(scope: &Scope, token: Option<&str>) {
    if token.is_none() {
        scope
            .warning("not logged in")
            .hint("run `ship login` first");
    }
}
```

```text
!   warn one replica was slow to start
Hint: run `ship logs web` to see why
```

`Scope::hint` is about the task or step as a whole, and is shown once that is
over. It fits when you know right there what to do about a failure. For hints
about a type of error, wherever it happens, see [Errors](errors.md#hints).

A finding about a file of the user, as a linter has, is a
[diagnostic](diagnostics.md). Something which is mostly of interest when looking
into a problem is better [logged](logs.md).

## Programs

fanfare doesn't run programs. Describe the one you run, pass on what it prints, and say
how it ended:

```rust
use std::io;
use std::process::Command;

use fanfare::{Exit, Scope};

fn cargo_build(scope: &Scope, package: &str) -> io::Result<()> {
    scope.step("cargo build").run(|scope| {
        let args = ["build", "--package", package];
        let process = scope.program("cargo", args).start();
        let output = Command::new("cargo").args(args).output()?;

        process.output(&output.stderr);
        process.end(output.status.code().map_or(Exit::Unknown, Exit::Code));

        if !output.status.success() {
            return Err(io::Error::other(format!("`cargo build`: {}", output.status)));
        }

        Ok(())
    })
}
```

What it printed is only shown if the step fails, below the program and exactly as it
printed it, with its colours:

```text
✗   1.8s api     building · cannot compile `api`
   cause api     `cargo build --release` exited with 101
     run api     cargo build --release · exit code 101
error[E0432]: unresolved import `crate::queue::Retry`
 --> api/src/jobs.rs:4:5
  |
4 | use crate::queue::Retry;
  |     ^^^^^^^^^^^^^^^^^^^ no `Retry` in `queue`

error: could not compile `api` (lib) due to 1 previous error
Hint: run `ship build api` to build it on its own
```

With `--verbose`, the program itself is shown when it starts and when it ends, with
what it printed in between, see [Reading the output](look.md#programs). If nothing else
is running, that is as it arrives, so pass it on line by line rather than all at the
end. Some programs are worth showing more or less often than that:

| Method | For a program which | Is shown |
|---|---|---|
| `lookup` | only looks something up, such as `git rev-parse HEAD` | with `--debug` |
| `shown` | the user asked for, such as with `ship run` | unless with `--quiet` |

`host` says where it runs, such as over `ssh`. A program which is dropped before it was
told how it ended was cancelled.

* Most programs leave out colours when they are captured. Many have a flag to
  force them.
* Don't let a program write to the terminal itself, or it ends up in the middle of
  what is drawn. If it has to, such as an editor, use
  [`interactive`](questions.md#programs-which-need-the-terminal).
* What isn't about a single program can be passed on with [`Scope::output`] instead.
  It is shown in the same way.

[`Scope::output`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html#method.output
