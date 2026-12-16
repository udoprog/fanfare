# Questions

A command can ask the user something while it runs:

```rust
use std::fs;

use anyhow::Result;
use fanfare::Scope;

fn clean(scope: &Scope, yes: bool) -> Result<()> {
    if !yes {
        let confirm = scope.confirm("delete 14 images?", "pass `--yes` to agree to it");

        if !confirm.ask()? {
            scope.step("deleting images").skip("not agreed to");
            return Ok(());
        }
    }

    let step = scope.step("deleting images");
    step.run(|_| fs::remove_dir_all("images"))?;
    Ok(())
}
```

This is the `ask` example, which asks three things in one of its tasks while the
others go on:

```text
?    ask web    publish web for everyone to see? · yes
?    ask web    which version? · 1.9.0
         3 tasks go on in the meantime
?    ask web    token for registry.example.com?
```

| | Answered with | Enter alone |
|---|---|---|
| `confirm` | yes or no | no, or yes with `default_yes` |
| `input` | something which is typed | asks again, or what is given to `default` |
| `secret` | something nobody should see | asks again |

* What is drawn makes way for the question. Other tasks go on behind it, and are
  shown again after it.
* One question is asked at a time. Others wait for their turn.
* An answer which makes no sense is refused, and the question is asked again with
  what is wanted:

```text
         answer `y` or `n`
?    ask web    publish web for everyone to see? [y/N]
```

What is typed for a `secret` is not shown, and is in no error and no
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

## Going on without an answer

Some questions can do without an answer. `ask_or` asks where someone can answer, and
otherwise goes on with what it is given. That is without a terminal, and once the
input ends. What to do instead is then shown as a hint, so the user still learns how
to choose:

```rust
use fanfare::{Error, Scope};

fn add_to_menu(scope: &Scope) -> Result<bool, Error> {
    let question = scope.confirm("add ship to the menu?", "pass `--menu` to add it");
    question.ask_or(false)
}
```

`input` has it too, with the text to go on with. Ctrl-C still ends the question with
an error, as does asking in a task or step which is over. A `secret` has no fallback.

An answer which is remembered must not be made up. `try_ask` gives `None` where nobody
answers, so that the question can be left open and asked again next time. It shows the
same hint, and fails as `ask_or` does:

```rust
use fanfare::{Error, Scope};

fn add_to_menu(scope: &Scope) -> Result<(), Error> {
    let question = scope.confirm("add ship to the menu?", "pass `--menu` to add it");

    match question.try_ask()? {
        Some(true) => scope.note("added to the menu, and remembered"),
        Some(false) => scope.note("left out of the menu, and remembered"),
        None => {}
    }

    Ok(())
}
```

`default_yes` and `default` say what Enter means, so they don't turn `None` into an
answer. In a [test](testing.md#questions), a recorder which is `attended`, or which has
run out of answers, is as when the input ends.

Where a command would do something else entirely when nobody can be asked, such as
listing what could be chosen in its error, `can_ask` says so up front:

```rust
use anyhow::{Result, bail};
use fanfare::Scope;

fn entrypoint(scope: &Scope, candidates: &[&str]) -> Result<String> {
    if !scope.can_ask() {
        bail!("pass `--entry`, one of: {}", candidates.join(", "));
    }

    Ok(scope.input("which program?", "pass `--entry`").ask()?)
}
```

## Ctrl-C

At Ctrl-C a question ends with an error. Pass it on, as with any other. It also fails
once the task or step it is asked in is over. While your application says that it
[reads input itself](#input-you-read-yourself), Ctrl-C ends it right away.

## In a future

`ask` blocks the thread, and with it every future which shares that thread. Use
`ask_async` there:

```rust
use fanfare::{Error, Scope};

async fn version(scope: &Scope, next: &str) -> Result<String, Error> {
    scope
        .input("which version?", "pass `--version`")
        .default(next)
        .ask_async()
        .await
}
```

## Programs which need the terminal

An editor, `ssh` or `sudo` needs the terminal for itself. `interactive` waits for its
turn and then leaves it the terminal, until what it returns is dropped. As with a
question, what is drawn makes way for it:

```rust
use std::io;
use std::process::{Command, ExitStatus};

use fanfare::Scope;

fn edit(scope: &Scope, path: &str) -> io::Result<ExitStatus> {
    let _terminal = scope.interactive();
    Command::new("vi").arg(path).status()
}
```

In a future use `interactive_async`, which lets others go on until it is its turn.

Only the task or step which has the terminal, and the steps in it, can ask a question
in the meantime. Those of others wait until it is dropped. So don't wait for another
task while you have it: if that one asks something, neither of them goes on.

This doesn't fail without a terminal, since many such programs can do without. If the
one you run can't, it says so itself.

A program you start gets the same Ctrl-C and handles it as it sees fit, while your
application is only asked to stop, as otherwise.

## Input you read yourself

A blocking read of stdin goes on after the first Ctrl-C, which only asks your
application to stop, so it takes a second one to get out. Use `reads_input` to say
that it is your own code which reads. Until what it returns is dropped, the first
Ctrl-C then ends your application right away, with the exit code 130:

```rust
use std::io;

use fanfare::Scope;

fn read_token(scope: &Scope) -> io::Result<String> {
    let _terminal = scope.interactive().reads_input();
    let mut token = String::new();
    io::stdin().read_line(&mut token)?;
    Ok(token.trim().to_owned())
}
```

Unlike a question, this also reads input which is piped in. Don't use it for a program
which handles Ctrl-C itself, such as a REPL, which would be left running after your
application has ended.
