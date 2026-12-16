# The fanfare manual

**fanfare** is an opinionated framework for command-line applications. An
application describes what it is doing, and how that is shown is left to the
library:

```rust
use std::{fs, io};

use fanfare::Scope;

fn install(scope: &Scope, files: &[&str]) -> io::Result<()> {
    for (n, name) in files.iter().enumerate() {
        scope.progress(n, files.len());
        scope.activity(name);
        fs::copy(format!("dist/{name}"), format!("/srv/shop/{name}"))?;
    }

    scope.result(format_args!("{} files", files.len()));
    Ok(())
}
```

This says what happens and nothing about how it looks. There is no layout, style
or symbol to pick, which is what makes applications built with fanfare alike.

It is said to a `Scope`, which is given to a function like any other argument. So
it is always plain to see who reports what, and where to.

These are early days: the API can still change between 0.x releases.

What an application is made of has a few names, which are used throughout:

| Concept | What it is | Example |
|---|---|---|
| **Group** | A command, and the tasks it is made of. | `upgrade` over 12 repositories |
| **Task** | A unit which succeeds or fails by itself. | one of the repositories |
| **Step** | A part of a task. Steps can have steps of their own. | `fetching`, `cargo build` |
| **Watch** | A command which keeps running, and its builds. | `serve`, which builds a site again when a file changes |
| **Scope** | Where something is reported to: the application, a task or a step. | what `install` is given above |
| **Feedback** | What a task or step has to say while it runs. | 3 of 10 files |
| **Outcome** | How a task or step ended. | skipped, since there is no key |
| **Result** | What the command was run for, which goes to stdout. | a table of what was deployed |
| **Diagnostic** | A finding about something the user can fix. | an unknown key in a manifest |

## Getting started

1. [Your first application](getting-started.md): a few lines which go all the
   way from setup to exit code, and the handles everything goes through.
2. [Groups, tasks and steps](tasks.md): what an application is made of, and the
   ways each part can end.
3. [Feedback](feedback.md): progress, warnings, hints, and what programs print.

## Building applications

4. [Many tasks at once](parallel.md): on threads or async, with Ctrl-C, and with
   a scheduler of your own.
5. [Errors](errors.md): what is shown of them, and hints for your own types.
6. [Logs](logs.md): what you and your dependencies log with `tracing` and `log`.
7. [Results](results.md): the lists, tables, diffs and data a command is run for.
8. [Diagnostics](diagnostics.md): findings about something the user can fix.
9. [Questions](questions.md): asking the user, and leaving the terminal to
   another program.
10. [Long-running commands](watching.md): servers, and builds which are made again
    when something changes.
11. [Testing](testing.md): checking what your application describes.

## Running applications

12. [Settings](settings.md): the flags and variables every application has.
13. [Reading the output](look.md): what each symbol, column and colour means.
