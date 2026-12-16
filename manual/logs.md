# Logs

`App` takes in what is logged through [`tracing`] and [`log`], by your application
and by its dependencies. It is shown together with everything else, and there is
nothing to set up. To have it shown as a part of a task, enter the span of its scope:

```rust
use std::io;

use fanfare::Scope;

fn pull(scope: &Scope, layers: usize) -> io::Result<()> {
    scope.step("pulling").run(|scope| {
        let _logs = scope.span().entered();
        tracing::info!(count = layers, "using cached layers");
        Ok(())
    })
}
```

This is the output of the `logs` example, where `registry` and `pool` are
dependencies:

```text
    info using the settings in `ship.toml`
    info using cached layers  count=12
!   warn registry::client: the registry answered slowly  took=4.1s
✓   3.0s pulling
!   warn pool: connection refused, trying again
!   warn pool: connection refused, trying again · 2 times
    info healthy  status=200
✓   2.4s checking health
```

* Fields follow the message.
* What a dependency logs has its target in front.
* A warning which is repeated right away is counted rather than shown again.

Logging an error doesn't make anything fail. Return one for that.

## Turning it off

Two features of fanfare are behind this, and both are enabled by default:

* `tracing01` takes in what is logged through `tracing` 0.1.
* `log04` takes in what is logged through `log` 0.4. It enables `tracing01`.

An application which has no use for logs can leave them out, along with the crates they
need:

```sh
cargo add fanfare --no-default-features
```

Add `--features tracing01` for `tracing` alone. Without either, `RUST_LOG` has no
effect, and `--debug` and `--trace` only add [lookups](feedback.md#programs) to what
`--verbose` shows.

## Which task it is from

An event can't say which task or step it is from, only which `tracing` span it
happened in. That is what the span of a scope is for. Nothing enters it for you, so
each function which logs, or calls a dependency which does, enters it itself:

```rust
use fanfare::Scope;
use tracing::Instrument;

fn pull(scope: &Scope) {
    let _logs = scope.span().entered();
    tracing::info!(count = 12, "using cached layers");
}

async fn pull_async(scope: Scope) {
    fetch().instrument(scope.span()).await;
}

async fn fetch() {
    tracing::info!(count = 12, "using cached layers");
}
```

An event which happens in none of them is shown outside of any task.

* If there are several, the innermost one counts. The span itself is never shown.
* A thread is in no span when it starts, so enter it there again.
* Don't hold on to what `entered` returns across an `.await`. Use `instrument` for a
  future, as above.

## Log or describe?

Logs are for somebody who looks into a problem. What everybody should see is better
[described](feedback.md), as it then has a place in the output: use a step rather
than `info!("uploading")`, and `Scope::warning` for what the user should do
something about.

## What is shown

Your application is heard from `info`, and everything else from `warn`. The person
running it can change that:

| | Your application | Dependencies |
|---|---|---|
| `--quiet` | `warn` | `warn` |
| | `info` | `warn` |
| `--debug` | `debug` | `warn` |
| `--trace` | `trace` | `warn` |

`--debug` and `--trace` also show the target of every event and the spans it
happened in:

```text
   debug logs: found settings  path=/srv/shop/ship.toml
    info logs: using the settings in `ship.toml`
    info logs: pull{image=web}: using cached layers  count=12
```

Your application is the crate with the name which was given to `App`. If it is made
up of several, or its crate is called something else, name those too:

```rust
use fanfare::{App, AppBuilder};

fn app() -> AppBuilder {
    App::builder("ship").crates(["ship-image", "ship-config"])
}
```

## RUST_LOG

`RUST_LOG` is the way to hear more from a dependency. It holds directives, separated
by commas:

| Directive | Shows |
|---|---|
| `debug` | everything from `debug` |
| `hyper=off` | nothing from `hyper` |
| `registry::client=trace` | everything from that module |
| `registry` | the same, for all of `registry` |

```sh
RUST_LOG=info,registry=trace ship deploy
```

A directive wins over the flags for what it is about, and one without a target is
about everything, your application included. Filters by span or by pattern, which
`EnvFilter` has, are not supported. One which makes no sense is ignored with a
warning.

## A subscriber of your own

If a `tracing` subscriber or a logger was installed before the `App` is started, it
stays, and its events aren't shown with the rest. To have them shown, add a
[`LogLayer`] to your subscriber and give the same one to [`AppBuilder::logs`]. The
flags and `RUST_LOG` then have no say in what is logged, so add a filter too, as the
layer has none:

```rust
use fanfare::{App, LogLayer};
use tracing::Level;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

fn start() -> App {
    let filter = Targets::new()
        .with_default(Level::WARN)
        .with_target("ship", Level::INFO);

    let layer = LogLayer::new();

    tracing_subscriber::registry()
        .with(layer.clone().with_filter(filter))
        .init();

    App::builder("ship").logs(&layer).start()
}
```

A filter which drops the spans of scopes leaves events without the task they are
from. Their target is `fanfare::scope` and their level `error`.

[`log`]: https://docs.rs/log
[`tracing`]: https://docs.rs/tracing
[`AppBuilder::logs`]: https://docs.rs/fanfare/latest/fanfare/struct.AppBuilder.html#method.logs
[`LogLayer`]: https://docs.rs/fanfare/latest/fanfare/struct.LogLayer.html
