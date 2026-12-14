# Diagnostics

A diagnostic is a finding about something the user can fix, such as what a linter
has to say about a file:

```rust
use fanfare::{Diagnostic, Scope};

fn check(scope: &Scope, path: &str, manifest: &str) -> bool {
    let mut is_fine = true;

    for (number, line) in (1..).zip(manifest.lines()) {
        if line.starts_with("tiemout") {
            let diagnostic = Diagnostic::error("unknown key `tiemout`")
                .rule("unknown-key")
                .file(path)
                .line(number)
                .column(1)
                .hint("did you mean `timeout`?");

            scope.emit(diagnostic);
            is_fine = false;
        }
    }

    is_fine
}
```

This is what the `check` example finds:

```text
!   warn image has no digest (unpinned-image)
      at services/api.toml:1:1
    note `latest` has changed 4 times in the last week
Hint: run `ship pin api` to keep it at what it is now
✗  error unknown key `tiemout` (unknown-key)
      at services/web.toml:3:1
Hint: did you mean `timeout`?
✗   5.2s ship check · 1 error · 1 warning
```

Everything but the message is optional:

* `rule` is what the user looks for to read more about it, or to turn it off.
* `file`, `line` and `column` say where it is. Lines and columns start at 1. Many
  terminals and editors open a location like the ones above when it is clicked.
* `note` helps to understand it, and `hint` says what to do about it.

Findings are shown as soon as they are emitted, and counted at the end. An error has
to be fixed, while a warning should be looked at. `Diagnostic::new` takes the
severity, for when that is up to a setting.

## A finding is not a failure

A task which finds an error has done its job. It is shown as one which didn't go
well, but the exit code is up to you, since not every command should end with an error
because of what it found. Return the one you want:

```rust,no_run
use std::process::ExitCode;
use std::{fs, io};

use fanfare::{App, Diagnostic, Scope};

fn main() -> ExitCode {
    let app = App::builder("ship").start();
    app.run(|scope| scope.step("check").run(check))
}

fn check(scope: &Scope) -> io::Result<ExitCode> {
    let manifest = fs::read_to_string("ship.toml")?;

    if !manifest.contains("image") {
        scope.emit(Diagnostic::error("there is no image").file("ship.toml"));
        return Ok(ExitCode::FAILURE);
    }

    Ok(ExitCode::SUCCESS)
}
```

In the same way, being unable to check something isn't a finding. Return an
[error](errors.md) for that, as for the file which can't be read above.

## Diagnostic or warning?

If the user fixes it in something of theirs, such as a file, it is a diagnostic. If
it is about the run itself, such as a server which is slow to answer, it is a
[warning](feedback.md#warnings-and-hints).
