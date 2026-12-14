use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Wake};

use super::*;

const INSTEAD: &str = "pass `--yes`";

fn confirm() -> Question {
    Confirm::new("go on?", INSTEAD).0
}

fn input() -> Question {
    Input::new("which version?", INSTEAD).0
}

#[test]
fn answers() {
    let yes = Confirm::new("go on?", INSTEAD).default_yes().0;
    let default = Input::new("which version?", INSTEAD).default("1.8.3").0;
    let optional = Input::new("which version?", INSTEAD).default("").0;
    let secret = Secret::new("password?", INSTEAD).0;

    for (question, typed, expected) in [
        (&confirm(), "", Ok("no")),
        (&confirm(), " Y ", Ok("yes")),
        (&confirm(), "YES", Ok("yes")),
        (&confirm(), "n", Ok("no")),
        (&confirm(), "maybe", Err("answer `y` or `n`")),
        (&yes, "", Ok("yes")),
        (&yes, "no", Ok("no")),
        (&input(), "", Err("this needs an answer")),
        (&input(), "  ", Err("this needs an answer")),
        (&input(), " 2.0.0\t", Ok("2.0.0")),
        (&default, "", Ok("1.8.3")),
        (&default, "2.0.0", Ok("2.0.0")),
        (&optional, "", Ok("")),
        (&secret, "", Err("this needs an answer")),
        // It can have anything in it, so nothing is taken away.
        (&secret, " a b ", Ok(" a b ")),
    ] {
        let answer = question.accept(typed);
        let answer = answer.as_deref().map_err(|wanted| *wanted);
        assert_eq!(answer, expected, "{question:?}: {typed:?}");
    }
}

#[test]
fn lines() {
    let secret = Secret::new("password?", INSTEAD).0;
    let default = Input::new("which\nversion?", INSTEAD).default("1.8.3").0;

    let line = |question: &Question| question.line(Line::default()).render(None);
    assert_eq!(line(&confirm()), "go on? [y/N]");
    assert_eq!(line(&input()), "which version?");
    assert_eq!(line(&default), "which version? [1.8.3]");
    assert_eq!(line(&secret), "password?");

    let line = secret.answered_line(Line::default(), "hunter2");
    assert_eq!(line.render(None), "password? · given");
}

#[test]
fn errors_say_what_to_do_instead() {
    let report = crate::Errors::new().report(&confirm().without_terminal());
    assert_eq!(report.message(), "cannot ask without a terminal");
    assert_eq!(report.causes(), ["go on?"]);
    assert_eq!(report.hints(), [INSTEAD]);
}

#[derive(Default)]
struct Woken(AtomicUsize);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn turns_are_taken_in_order() {
    let turns = Turns::default();
    let [first, second, third] = [(); 3].map(|()| turns.queue());
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(woken.clone());

    assert!(first.wait(&|| false));
    assert!(third.poll(&waker).is_pending());

    // Whoever gives up doesn't hold up those behind it.
    assert!(!second.wait(&|| true));
    drop(second);
    assert_eq!(woken.0.load(Ordering::Relaxed), 0);

    drop(first);
    assert_eq!(woken.0.load(Ordering::Relaxed), 1);
    assert!(third.poll(&waker).is_ready());
}

#[test]
fn a_turn_is_waited_for() {
    let turns = Turns::default();
    let first = turns.queue();
    let second = turns.queue();

    thread::scope(|scope| {
        let waiting = scope.spawn(|| second.wait(&|| false));
        drop(first);
        assert!(waiting.join().unwrap());
    });
}

#[test]
fn asking_in_a_future_without_a_terminal_fails_at_once() {
    let ((), described) = crate::testing::record(|_| {
        let mut asking = std::pin::pin!(Confirm::new("go on?", INSTEAD).ask_async());

        let Poll::Ready(result) = asking
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("it waits for an answer");
        };

        assert!(result.is_err());
    });

    assert_eq!(described.questions(), ["go on?"]);
}
