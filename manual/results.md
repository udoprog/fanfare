# Results

A result is what the command was run for: the files it found, what is deployed, or
how something would change. It goes to stdout, and everything else to stderr, so it
can be piped to another program or written to a file.

There are four kinds: a list, a table, a diff and [data](#data). All of them are
described first and then printed through a [scope](getting-started.md#handles):

```rust
use fanfare::{List, Scope};

fn show(scope: &Scope, services: &[&str]) {
    let manifests = services.iter().map(|name| format!("services/{name}.toml"));
    scope.print(List::new(manifests));
}
```

```text
services/api.toml
services/billing.toml
services/search.toml
services/web.toml
services/worker.toml
```

* Results printed in a task, or in one of its steps, are written once that task is
  over, right below its line and in the order they were printed. A long run over many
  repositories therefore shows what came out of each as it goes. A task which failed
  or was cancelled has its results written too.
* Results printed outside of any task are written once the run is over.
* Results are never in the middle of something else. In a terminal what is drawn
  makes way for them and is drawn again below.
* A command with a single group or outermost step ends with its result if it went
  well. There is then no last line which says that it is done.
* If they can't be written, the exit code is 1. Being cut short by the likes of
  `head` is fine.

This is different from [`Scope::result`](feedback.md#a-short-result), which says
what came out of a step in a few words.

## Tables

Describe the columns, and then add a row at a time:

```rust
use fanfare::{Cell, Scope, Table};

fn show(scope: &Scope, services: &[(&str, u32, u64, &str)]) {
    let mut table = Table::new()
        .column("service")
        .number("revision")
        .number("image")
        .column("note");

    for (name, revision, size, note) in services {
        table.row([
            Cell::from(*name),
            Cell::from(*revision),
            Cell::bytes(*size),
            Cell::from(*note),
        ]);
    }

    scope.print(table);
}
```

The `results` example has one more:

```text
SERVICE  REVISION    IMAGE  DEPLOYED    NOTE
api           118  31.0 MB  2026-12-09
billing         7  22.4 MB  2026-11-30  frozen until the audit is done
search         64  64.7 MB  2026-12-02
web            42  48.2 MB  2026-12-11  new landing page
worker         23  18.3 MB  2026-12-11
```

In a terminal which is too narrow the widest columns of text are cut short. Numbers
never are, since part of a number looks like another one. `Cell::bytes` picks a unit
that fits.

## What parts mean

An item of a list or a cell of a table can be a `Text`, whose parts can say what they
mean. Fanfare picks how that looks, so it looks the same in every application:

```rust
use fanfare::{Cell, List, Scope, Table, Text};

fn show(scope: &Scope) {
    let mut list = List::default();
    list.push(Text::new().path("Cargo.toml").plain(": ").emphasis("no license"));
    list.push("README.md: up to date");
    scope.print(list);

    let mut table = Table::new().column("crate").column("from").column("to");

    table.row([
        Cell::from("serde"),
        Cell::from(Text::new().removed("1.0.219")),
        Cell::from(Text::new().added("1.0.228")),
    ]);

    scope.print(table);
}
```

| Meaning | For |
|---|---|
| `emphasis` | What stands out from what is around it. |
| `added` | What was added, or is new. |
| `removed` | What was removed, or is gone. |
| `path` | The path of a file or directory. |
| `muted` | What is less important than what is around it. |

`Text::mark` takes a `Meaning`, for when which one it is depends on something. The
meanings are only shown by colour, so the text has to make sense without it, which is
how it is written when there is no colour. Text which is already coloured, such as
with escape sequences, can't be passed on: the escape sequences would be shown as
text.

A part can also link somewhere, such as to the file it names:

```rust
use fanfare::{List, Scope, Text};

fn show(scope: &Scope) {
    let mut list = List::default();

    list.push(
        Text::new()
            .link(Text::new().path("guide.pdf"), "file:///docs/guide.pdf")
            .plain(": ")
            .link("page 4", "file:///docs/guide.pdf#page=4"),
    );

    scope.print(list);
}
```

Where it is coloured, it is written as a terminal hyperlink, which opens the link when
it is clicked in a terminal which supports them. Everywhere else only the text is
written, so the text has to make sense on its own.

## Diffs

A diff is about one file, with the text before and after:

```rust
use fanfare::{Diff, Scope};

fn show(scope: &Scope, old: &str, new: &str) {
    scope.print(Diff::changed("services/web.toml", old, new));
    scope.print(Diff::created("services/cache.toml", "replicas = 1\n"));
}
```

In a terminal it is made to be read:

```text
services/web.toml
   1   image = "web"
   2   port = 8080
   3 - replicas = 2
   3 + replicas = 3
   4   timeout = "30s"
services/cache.toml · new file
   1 + image = "cache"
   2 + replicas = 1
```

Of a long diff only the first 40 lines under its path are shown there, followed by
how many more there are, so that one large file doesn't bury the rest. Whoever runs
the application sees all of it with [`--verbose`](settings.md).

Anywhere else it is a patch which `git apply` takes:

```text
diff --git a/services/web.toml b/services/web.toml
--- a/services/web.toml
+++ b/services/web.toml
@@ -1,4 +1,4 @@
 image = "web"
 port = 8080
-replicas = 2
+replicas = 3
 timeout = "30s"
```

Nothing is printed for a file which didn't change, so there is no need to check. Use
a path which is relative to where the patch is to be applied.

## Data

Some of what a command is run for is read as it is, such as a stylesheet it compiled
or a file it generated. Print it as `Data`, which takes a string or bytes:

```rust
use fanfare::{Data, Scope};

fn show(scope: &Scope, css: String) {
    scope.print(Data::new(css));
}
```

It is written to stdout byte for byte. Tabs, line endings and escape sequences stay,
nothing is cut short or coloured, and no newline is added, so end it with one if it
needs one. That is so in a terminal too, which obeys what it is sent. Text from
elsewhere which is meant to be read is safer as a list. A Windows console only takes
UTF-8, so anything else can only be piped or written to a file there.

Like the other results it is written once the task it was printed in is over, or
once the run is over if that was outside of any task, in the order it was printed.

## For other programs

When stdout isn't a terminal nothing is cut short, and there is no colour unless it
was [asked for](settings.md#colour). A list is then one item on each line, and a
diff a patch. Both are fine to read from a script.

A table is for people, no matter where it goes. If programs need what is in it, give
your application an output for them, such as a flag for JSON. Print that as
[data](#data), so that it goes to stdout like any other result.
