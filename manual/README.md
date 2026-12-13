# The fanfare manual

**fanfare** is an opinionated framework for command-line applications. An
application describes what it is doing, and how that is shown is left to the
library:

```rust
use std::io;

fn deploy(services: &[&str]) -> io::Result<()> {
    fanfare::step("deploying", || {
        for (n, name) in services.iter().enumerate() {
            fanfare::progress(n, services.len());
            fanfare::activity(name);
            restart(name)?;
        }

        fanfare::result("all services restarted");
        Ok(())
    })
}
```

This says what happens and nothing about how it looks. There is no layout, style
or symbol to pick, which is what makes applications built with fanfare alike.

It is early days: applications can describe what they do, but nothing of it is
drawn so far, and there is no release.

## Concepts

| Concept | What it is | Example |
|---|---|---|
| **Group** | A command, and the tasks it is made of. | `upgrade` over 12 repositories |
| **Task** | A unit which succeeds or fails by itself. | one of the repositories |
| **Step** | A part of a task. Steps can have steps of their own. | `fetching`, `cargo build` |
| **Watch** | A command which keeps running, and its builds. Each has a reason to start, other than the first. | `serve`, which builds a site again when a file changes |
| **Feedback** | What a task or step is on, how far it has come, what a program it runs printed, warnings and hints. | 3 of 10 files |
| **Outcome** | How a task or step ended: ok, failed, skipped with a reason, or cancelled. A short result can go with it. | skipped, since there is no key |
| **Result** | What the command was run for, which goes to stdout: a list, a table or a diff. | a table of what was deployed |

A small application only needs steps. One which isn't run in a task is a task of
its own, so there is no group or task to set up first.
