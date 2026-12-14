# Testing

Test what your application describes, and not what it looks like. The
[look](look.md) can change with any release, while a step that was skipped for a
reason is something your application decided.

`testing::record` runs a closure, and returns what that does along with what was
described:

```rust
use std::io;

use fanfare::testing::{self, Outcome};

fn publish(is_public: bool) -> io::Result<()> {
    fanfare::step("publishing", || {
        if !is_public {
            fanfare::skip("uploading", "not public");
            return Ok(());
        }

        fanfare::step("uploading", || {
            fanfare::result("5 layers");
            Ok(())
        })
    })
}

let (result, described) = testing::record(|| publish(true));
assert!(result.is_ok());

let step = described.task("publishing").step("uploading");
assert_eq!(step.outcome(), Outcome::Ok);
assert_eq!(step.result(), Some("5 layers"));

let (_, described) = testing::record(|| publish(false));
let step = described.task("publishing").step("uploading");
assert_eq!(step.outcome(), Outcome::Skipped("not public"));
```

* Ask for a task or step by its name. If there is none, or more than one, the test
  fails and prints everything which was described.
* Call the functions of your application, and not the part with `App`. Nothing is
  installed for the process, and tests which run at the same time don't see each
  other.
* Threads and spawned futures only take part if they are
  [wrapped](tasks.md#threads-and-spawned-futures), as they have to be anyway.
* How long things take is not recorded.

`record_async` does the same for a future. Everything there is to ask for is in the
docs of [`testing`].

## Results

Lists, tables and diffs are recorded as they were described:

```rust
use fanfare::{List, testing};

let (_, described) = testing::record(|| List::new(["api", "web"]).print());
assert_eq!(described.list().items(), ["api", "web"]);
```

## Questions

Nobody is there to answer a [question](questions.md), so it fails as it does in CI.
`Recorder` gives the answers, as they would be typed:

```rust
use fanfare::testing::Recorder;
use fanfare::{Confirm, Error};

fn may_clean() -> Result<bool, Error> {
    Confirm::new("delete 14 images?", "pass `--yes` to agree to it").ask()
}

let (answer, described) = Recorder::new()
    .answer("delete 14 images?", "y")
    .record(may_clean);

assert!(matches!(answer, Ok(true)));
assert_eq!(described.questions(), ["delete 14 images?"]);

let (answer, _) = Recorder::new().record(may_clean);
assert!(answer.is_err());
```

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

let (_, described) = Recorder::new().errors(errors()).record(|| {
    fanfare::step("fetching", || Err::<(), _>(io::Error::other("offline")))
});

let task = described.task("fetching");
assert_eq!(task.outcome(), Outcome::Failed);
assert_eq!(task.error(), Some("offline"));
assert_eq!(task.hints(), ["try again"]);
```

## Ctrl-C

Set the current interrupt to see what your code does after Ctrl-C:

```rust
use std::io;

use fanfare::Interrupt;
use fanfare::testing::{self, Outcome};

fn upload() -> io::Result<()> {
    fanfare::step("uploading", || {
        if Interrupt::current().is_set() {
            return Err(io::Error::other("interrupted"));
        }

        Ok(())
    })
}

let (_, described) = testing::record(|| {
    Interrupt::current().set();
    upload()
});

assert_eq!(described.task("uploading").outcome(), Outcome::Cancelled);
```

## Logs

What is logged with `tracing` is recorded at every level. The `log` crate only has one
logger for the whole process, so its events aren't recorded unless you install one.
The docs of [`testing`](https://docs.rs/fanfare/latest/fanfare/testing/index.html#log-events)
show how.

[`testing`]: https://docs.rs/fanfare/latest/fanfare/testing/index.html
