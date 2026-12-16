# Testing

Test what your application describes, and not what it looks like. The
[look](look.md) can change with any release, while a step that was skipped for a
reason is something your application decided.

A `Recorder` is a [`Scope`] which records what is reported to it. Give it to what
you test, and end it to get what was described:

```rust
use std::io;

use fanfare::Scope;
use fanfare::testing::{Outcome, Recorder};

fn publish(scope: &Scope, is_public: bool) -> io::Result<()> {
    scope.step("publishing").run(|scope| {
        let step = scope.step("uploading");

        if !is_public {
            step.skip("not public");
            return Ok(());
        }

        step.result("5 layers");
        step.ok();
        Ok(())
    })
}

let recorder = Recorder::new();
assert!(publish(&recorder, true).is_ok());
let described = recorder.end();

let step = described.task("publishing").step("uploading");
assert_eq!(step.outcome(), Outcome::Ok);
assert_eq!(step.result(), Some("5 layers"));

let recorder = Recorder::new();
assert!(publish(&recorder, false).is_ok());
let described = recorder.end();

let step = described.task("publishing").step("uploading");
assert_eq!(step.outcome(), Outcome::Skipped("not public"));
```

* Ask for a task or step by its name. If there is none, or more than one, the test
  fails and prints everything which was described.
* Call the functions of your application, and not the part with `App`. A recorder
  installs nothing for the process, so tests which run at the same time don't see
  each other.
* Other threads and spawned futures can report to it through a clone of the scope.
* Once it has ended, what is still running is cancelled, and what is reported later
  is ignored.
* How long things take is not recorded.

`testing::record` is a short form, which gives the scope to a closure and returns
what that does along with what was described. `record_async` does the same for a
future. Everything there is to ask for is in the docs of [`testing`].

## Results

Lists, tables, diffs and data are recorded as they were described:

```rust
use fanfare::{List, testing};

let (_, described) = testing::record(|scope| scope.print(List::new(["api", "web"])));
assert_eq!(described.list().items(), ["api", "web"]);
```

## Questions

Nobody is there to answer a [question](questions.md), so it fails as it does in CI.
`Recorder` gives the answers, as they would be typed:

```rust
use fanfare::testing::Recorder;
use fanfare::{Error, Scope};

fn may_clean(scope: &Scope) -> Result<bool, Error> {
    let confirm = scope.confirm("delete 14 images?", "pass `--yes` to agree to it");
    confirm.ask()
}

let recorder = Recorder::new().answer("delete 14 images?", "y");
assert!(matches!(may_clean(&recorder), Ok(true)));
assert_eq!(recorder.end().questions(), ["delete 14 images?"]);

let recorder = Recorder::new();
assert!(may_clean(&recorder).is_err());
```

A recorder which is given an answer has someone there, so `can_ask` is true and a
question it has no answer for fails as it does once the input ends. `attended` says
someone is there without giving any answer.

## Errors

Hints which come from `Errors` are only there if the recorder is given it. Use the
same function as for `App`:

```rust
use std::io;

use fanfare::Errors;
use fanfare::testing::{Outcome, Recorder};

fn errors() -> Errors {
    Errors::new().on(|_: &io::Error, report| report.hint("try again"))
}

let recorder = Recorder::new().errors(errors());
recorder.step("fetching").fail_with(&io::Error::other("offline"));
let described = recorder.end();

let task = described.task("fetching");
assert_eq!(task.outcome(), Outcome::Failed);
assert_eq!(task.error(), Some("offline"));
assert_eq!(task.hints(), ["try again"]);
```

## Ctrl-C

Set the interrupt of the recorder to see what your code does after Ctrl-C:

```rust
use std::io;

use fanfare::Scope;
use fanfare::testing::{Outcome, Recorder};

fn upload(scope: &Scope) -> io::Result<()> {
    scope.step("uploading").run(|scope| {
        if scope.interrupt().is_set() {
            return Err(io::Error::other("interrupted"));
        }

        Ok(())
    })
}

let recorder = Recorder::new();
recorder.interrupt().set();
assert!(upload(&recorder).is_err());

let described = recorder.end();
assert_eq!(described.task("uploading").outcome(), Outcome::Cancelled);
```

## Logs

Give your test a `tracing` subscriber with the layer of the recorder to record what is
logged:

```rust
use fanfare::testing::Recorder;
use tracing_subscriber::prelude::*;

let recorder = Recorder::new();
let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

tracing::subscriber::with_default(subscriber, || {
    let step = recorder.step("pulling");
    step.span().in_scope(|| tracing::info!("using cached layers"));
    step.ok();
});

let described = recorder.end();
assert_eq!(described.task("pulling").logs()[0].message(), "using cached layers");
```

The `log` crate only has one logger for the whole process, so its events aren't
recorded unless you install one. The docs of [`Recorder::log_layer`] show how.

[`Recorder::log_layer`]: https://docs.rs/fanfare/latest/fanfare/testing/struct.Recorder.html#method.log_layer
[`testing`]: https://docs.rs/fanfare/latest/fanfare/testing/index.html
[`Scope`]: https://docs.rs/fanfare/latest/fanfare/struct.Scope.html
