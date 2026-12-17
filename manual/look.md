# Reading the output

Applications built with fanfare share the same look, so once you can read the output
of one you can read that of all of them. Here the application is called `ship`.

**The look is not covered by semantic versioning.** Any release of fanfare can change
it, when there is a better one. Don't parse what is shown in a terminal or written to
stderr, and don't compare it in [tests](testing.md). Scripts should read
[stdout](results.md#for-other-programs) and the [exit
code](getting-started.md#the-exit-code).

## Columns

```text
✗   1.8s api     building · cannot compile `api`
   cause api     `cargo build --release` exited with 101
```

From left to right:

1. A symbol for how it went. A line without one adds to the line above it, or is a
   note or a log, which nothing is wrong with.
2. How long it took, or a word for what kind of line it is.
3. The task it is about, if there are several.
4. What it is about. `building › compiling` is the step `compiling` in the step
   `building`. What came out of it follows after a `·`.

The columns line up. The one with the task is as wide as the longest name, up to a
third of the terminal, or 24 columns in [plain output](settings.md#live-and-plain).
A longer name is written in full, followed by one space, so what comes after it
starts further to the right than in the other lines. In what is [still
running](#while-it-runs) such a name has its start cut off instead, and starts with
`…`.

Two things have no columns. What a program printed is shown exactly as it printed it,
and a hint starts with `Hint:`, right below what it is about.

An error, a cause, a warning or a note on a task or step whose text runs over several
lines, such as one which shows the source it is about, has its first line where it
would be. The lines after it follow right below, indented as far as the message and
otherwise as they are.

## Symbols

| Symbol | Meaning | Colour |
|---|---|---|
| `✓` | It went well. | green |
| `✗` | It failed, or an error was found. | red |
| `○` | It was skipped, as there was no need for it. | grey |
| `■` | It was cancelled, such as by Ctrl-C. | yellow |
| `!` | A warning. | bright yellow |
| `▸` | It is running. | accent |
| `⠋` | The application is running. This one spins. | accent |
| `●` | It is up, and waits for something to change. | accent |
| `?` | A question to you. | accent |

The accent is what sets an application apart from others: blue, magenta or cyan. Its
name has the same colour. The exact shades are up to your terminal.

Nothing is said by colour alone. Without it the symbols and words are the same.

## Words

| Word | What the line is |
|---|---|
| `error` | Why something failed, or an error which was found or logged. |
| `warn` | A warning, or one which was found or logged. |
| `cause` | Why the line above it happened. |
| `at` | Where a finding is: the file, line and column. |
| `note` | More about a task, step or finding. |
| `run` | A program which is run. |
| `info`, `debug`, `trace` | A [log](logs.md). |
| `ask` | A [question](questions.md). |

## While it runs

In a terminal, what is running is below everything which is over:

```text
▸   2.6s web     building 43/48
▸   0.4s billing uploading 10.8 MB/24.0 MB
▸   0.8s search  building 13/44
▸   0.3s mailer  building 6/20
⠦   2.6s ship deploy ━━━━━━────────────── 3/9 · 1 failed
```

* There is a line for each thing which is going on, with how long it has been, and how
  far it has come. If there are too many, the last of them says how many more there
  are.
* The last line is about all of it: how many of the tasks are over, and how many of
  those failed.
* With many tasks, a step which is over has no line of its own unless it failed. It
  does in [plain output](settings.md#live-and-plain) and with `--verbose`.

After Ctrl-C the last line says that it is stopping. Press it again to not wait for
that.

## While it waits

The last line of a [command which keeps running](watching.md) has what it forwards
and watches below it, without a symbol or a time:

```text
●        quill serve · http://127.0.0.1:8080 · waiting for changes
         forwarding /search to http://127.0.0.1:7700
         watching docs, quill.toml
```

A long list of paths is cut short, and ends with how many more there are.

## Programs

With `--verbose`, a program which is run is shown when it starts and when it ends, with
what it printed in between:

```text
     run building › compiling › cargo build --release
   Compiling libc v0.2.180
   Compiling syn v2.0.111
   Compiling serde v1.0.228
   Compiling bytes v1.11.0
   Compiling tokio v1.48.0
   Compiling hyper v1.8.1
   Compiling rustls v0.23.35
   Compiling web v0.1.0
✓   2.8s building › compiling › cargo build --release
```

It is quoted so that it can be pasted into a shell, and followed by `on` and a host if
it ran on another one. If it didn't exit with 0, its last line says how it ended, such
as `exit code 101`, `signal 9` or `cancelled`. While several tasks run, what it printed
follows its last line instead.

## When it is over

```text
✗  error api     cannot compile `api`: `cargo build --release` exited with 101
Hint: run `ship build api` to build it on its own
✗   7.8s ship deploy · 7 ok · 1 skipped · 1 failed
```

The last line has how long it took, the name of the application and the command, and
how its tasks ended. With many tasks, those which failed are repeated right above it.
`not started` counts tasks whose turn never came, since it was stopped before that.

A command which prints a [result](results.md), such as a table, ends with that instead
if it went well.

## Results

The parts of a result which [mean something](results.md#what-parts-mean) are only set
apart by colour:

| Meaning | Colour |
|---|---|
| emphasis | bold |
| added | green |
| removed | red |
| path | magenta |
| muted | grey |

The headings of a table are bold and in capitals. A diff in a terminal has the lines
which were added in green and those which were removed in red. A long one is cut
after 40 lines, unless [`--verbose`](settings.md) is given.
