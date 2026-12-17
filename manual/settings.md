# Settings

How much is shown, and whether in colour, is up to whoever runs an application. The
flags and variables for that are the same in every application built with fanfare.
Here it is called `ship`.

| Flag | What it does |
|---|---|
| `--quiet`, `-q` | Only show what is wrong, and results. |
| `--verbose`, `-v` | Show every step, the [programs](feedback.md#programs) which are run and what they print even if they succeed, and long [diffs](results.md#diffs) in full. |
| `--debug` | The same, programs which only look something up, and the debug logs of the application. |
| `--trace` | The same, and its trace logs. |
| `--color <WHEN>` | Use colour: `auto`, `always` or `never`. |
| `--plain` | Don't redraw anything. |

| Variable | What it does |
|---|---|
| `SHIP_COLOR` | The same as `--color`. |
| `SHIP_PLAIN` | The same as `--plain`, if it is set to `1`. |
| `NO_COLOR` | Don't use colour, in any application which knows of it. |
| `CLICOLOR_FORCE`, `FORCE_COLOR` | Use colour even without a terminal. |
| `RUST_LOG` | Which [logs](logs.md#rust_log) to show, such as `debug,hyper=off`. |

The variables of an application start with its name in upper case, where anything but
letters and digits is a `_`. They are `MY_TOOL_COLOR` and `MY_TOOL_PLAIN` for
`my-tool`.

If several of these are there, the [docs of `Flags`][precedence] have tables of which
one counts.

## Colour

Colour is used for what goes to a terminal. That is decided for stdout and stderr on
their own, so a [result](results.md) which is written to a file has none, while what
is still shown in the terminal does.

Many CI systems show colours but have no terminal. Set `SHIP_COLOR=always`, or
`FORCE_COLOR=1` for every application there.

## Live and plain

In a terminal, what is running is redrawn in place. This is called live:

```text
▸   2.6s web     building 43/48
▸   0.4s billing uploading 10.8 MB/24.0 MB
▸   0.8s search  building 13/44
▸   0.3s mailer  building 6/20
⠦   2.6s ship deploy ━━━━━━────────────── 3/9 · 1 failed
```

Plain output only has lines which stay, so it fits in a file or the log of a CI job.
It is used by itself when stderr isn't a terminal, and `--plain` asks for it. Since
nothing moves there, the steps of every task are shown as they end. Something which
runs for half a minute is mentioned, and then again less and less often, so that a
quiet log isn't taken for one which is stuck.

## In your application

With the `clap` feature, `Flags` is flattened into your own arguments:

```sh
cargo add fanfare --features clap
```

```rust,no_run
use std::io;
use std::process::ExitCode;

use clap::Parser;
use fanfare::{Accent, App, Flags, Scope};

/// Deploy a service.
#[derive(Parser)]
struct Args {
    service: String,
    #[command(flatten)]
    flags: Flags,
}

fn main() -> ExitCode {
    let args = Args::parse();

    let app = App::builder("ship")
        .accent(Accent::Magenta)
        .flags(args.flags)
        .start();

    app.run(|scope| scope.step(format!("deploy {}", args.service)).run(deploy))
}

fn deploy(scope: &Scope) -> io::Result<()> {
    scope.result("revision 42");
    Ok(())
}
```

They can be given before and after a subcommand. Without `clap`, set the fields of
`Flags` yourself. The variables work either way.

## Output of your own

What goes through fanfare follows these settings by itself. An application which writes
something by other means, such as its help, can ask for them: `is_colored` says whether
stdout or stderr is to be coloured, and `is_live` whether what is running is redrawn in
place. Both can be asked of a scope, and of the builder before the application is
started:

```rust,no_run
use fanfare::{App, Stream};

let builder = App::builder("ship");

if builder.is_colored(Stream::Stdout) {
    println!("\x1b[1mUsage:\x1b[0m ship <service>");
} else {
    println!("Usage: ship <service>");
}

let app = builder.start();

if !app.is_live() {
    eprintln!("no live progress here");
}
```

On the builder, pass on the flags first, since they are a part of the answer.

What an application picks is its name and an accent: blue, magenta or cyan, which sets
it apart from others. There is nothing else to configure.

[precedence]: https://docs.rs/fanfare/latest/fanfare/struct.Flags.html#precedence
