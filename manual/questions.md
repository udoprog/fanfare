# Questions

A command can ask the user something while it runs:

```rust
use std::fs;

use anyhow::Result;
use fanfare::Confirm;

fn clean(yes: bool) -> Result<()> {
    if !yes {
        let confirm = Confirm::new("delete 14 images?", "pass `--yes` to agree to it");

        if !confirm.ask()? {
            fanfare::skip("deleting images", "not agreed to");
            return Ok(());
        }
    }

    fanfare::step("deleting images", || fs::remove_dir_all("images"))?;
    Ok(())
}
```

This is the `ask` example, which asks three things in one of its tasks while the
others go on:

```console
?    ask web    publish web for everyone to see? · yes
?    ask web    which version? · 1.9.0
         3 tasks go on in the meantime
?    ask web    token for registry.example.com?
```

| | Answered with | Enter alone |
|---|---|---|
| `Confirm` | yes or no | no, or yes with `default_yes` |
| `Input` | something which is typed | asks again, or what is given to `default` |
| `Secret` | something nobody should see | asks again |

* What is drawn makes way for the question. Other tasks go on behind it, and are
  shown again after it.
* One question is asked at a time. Others wait for their turn.
* An answer which makes no sense is refused, and the question is asked again with
  what is wanted:

```console
         answer `y` or `n`
?    ask web    publish web for everyone to see? [y/N]
```

What is typed for a `Secret` is not shown, and is in no error and no
[test](testing.md). What you do with it after that is up to you.

## Without a terminal

Nobody can answer in CI, or when the input comes from another program. A question
then fails at once, and never waits. That is what its second argument is for: it says
what to do instead, and is shown as a hint:

```text
✗   0.0s web    publish 1/4 · cannot ask without a terminal
   cause web    publish web for everyone to see?
Hint: pass `--yes` to publish it without asking
```

So each question needs another way to answer it, such as a flag or a variable. Look
at that first, and only ask if it isn't there.

It is stdin and stderr which have to be a terminal. Questions are still asked when
the output is [plain](settings.md#live-and-plain) because of `--plain`, or when stdout
goes to a file.

## Ctrl-C

At Ctrl-C a question ends with an error. Pass it on, as with any other.

## In a future

`ask` blocks the thread, and with it every future which shares that thread. Use
`ask_async` there:

```rust
use fanfare::{Error, Input};

async fn version(next: &str) -> Result<String, Error> {
    Input::new("which version?", "pass `--version`")
        .default(next)
        .ask_async()
        .await
}
```

## Programs which need the terminal

An editor, `ssh` or `sudo` needs the terminal for itself. Run it in `interactive`, or
in `interactive_async` for a future. As with a question, what is drawn makes way for
it:

```rust
use std::io;
use std::process::{Command, ExitStatus};

fn edit(path: &str) -> io::Result<ExitStatus> {
    fanfare::interactive(|| Command::new("vi").arg(path).status())
}
```

This doesn't fail without a terminal, since many such programs can do without. If the
one you run can't, it says so itself.
