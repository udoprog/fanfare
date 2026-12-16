use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Wake};

use super::*;
use crate::model::Ids;
use crate::testing::{Recorder, record};

const INSTEAD: &str = "pass `--yes`";

fn confirm() -> Question {
    Recorder::new().confirm("go on?", INSTEAD).0
}

fn input() -> Question {
    Recorder::new().input("which version?", INSTEAD).0
}

#[test]
fn answers() {
    let scope = Recorder::new();
    let yes = scope.confirm("go on?", INSTEAD).default_yes().0;
    let default = scope.input("which version?", INSTEAD).default("1.8.3").0;
    let optional = scope.input("which version?", INSTEAD).default("").0;
    let secret = scope.secret("password?", INSTEAD).0;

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
    let scope = Recorder::new();
    let secret = scope.secret("password?", INSTEAD).0;
    let default = scope.input("which\nversion?", INSTEAD).default("1.8.3").0;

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

fn path(nodes: &[NodeId]) -> Arc<[NodeId]> {
    nodes.into()
}

#[test]
fn turns_are_taken_in_order() {
    let turns = Turns::default();
    let ids = Ids::default();
    let [first, second, third] = [(); 3].map(|()| turns.queue(&path(&[ids.node()]), Use::Question));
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
    let ids = Ids::default();
    let [first, second] = [(); 2].map(|()| turns.queue(&path(&[ids.node()]), Use::Program));
    assert!(first.wait(&|| false));

    thread::scope(|threads| {
        let waiting = threads.spawn(|| second.wait(&|| false));
        drop(first);
        assert!(waiting.join().unwrap());
    });
}

#[test]
fn those_at_or_below_who_has_the_terminal_go_ahead() {
    let turns = Turns::default();
    let ids = Ids::default();
    let [task, step, sibling, other] = [(); 4].map(|()| ids.node());
    let waker = Waker::noop();

    let program = turns.queue(&path(&[task, step]), Use::Program);
    assert!(program.poll(waker).is_ready());

    // It makes no difference that these were there first.
    let others = [&[][..], &[task], &[task, sibling], &[other]]
        .map(|nodes| turns.queue(&path(nodes), Use::Question));

    let same = turns.queue(&path(&[task, step]), Use::Program);
    let below = turns.queue(&path(&[task, step, ids.node()]), Use::Program);
    assert!(same.poll(waker).is_ready());
    assert!(below.poll(waker).is_ready());

    let first = turns.queue(&path(&[task, step]), Use::Question);
    let second = turns.queue(&path(&[task, step]), Use::Question);
    assert!(first.poll(waker).is_ready());
    // Nobody can answer two questions at once.
    assert!(second.poll(waker).is_pending());
    drop(first);
    assert!(second.poll(waker).is_ready());
    drop(second);

    for left in [program, same, below] {
        assert!(others.iter().all(|turn| turn.poll(waker).is_pending()));
        drop(left);
    }

    for turn in others {
        assert!(turn.poll(waker).is_ready());
    }
}

#[test]
fn everything_is_below_what_is_outside() {
    let turns = Turns::default();
    let ids = Ids::default();
    let outside = turns.queue(&path(&[]), Use::Program);
    let task = turns.queue(&path(&[ids.node()]), Use::Question);
    assert!(outside.wait(&|| false));
    assert!(task.poll(Waker::noop()).is_ready());
}

#[test]
fn those_below_are_woken_once_the_terminal_is_left_to_a_program() {
    let turns = Turns::default();
    let ids = Ids::default();
    let [task, step, other] = [(); 3].map(|()| ids.node());
    let woken = Arc::new(Woken::default());

    let asked = turns.queue(&path(&[other]), Use::Question);
    assert!(asked.wait(&|| false));

    let program = turns.queue(&path(&[task]), Use::Program);
    let below = turns.queue(&path(&[task, step]), Use::Question);
    assert!(program.poll(Waker::noop()).is_pending());
    assert!(below.poll(&Waker::from(woken.clone())).is_pending());

    drop(asked);
    assert_eq!(woken.0.load(Ordering::Relaxed), 0);
    assert!(program.poll(Waker::noop()).is_ready());
    assert_eq!(woken.0.load(Ordering::Relaxed), 1);
    assert!(below.poll(Waker::noop()).is_ready());
}

#[test]
fn asking_in_a_future_without_a_terminal_fails_at_once() {
    let ((), described) = record(|scope| {
        let mut asking = std::pin::pin!(scope.confirm("go on?", INSTEAD).ask_async());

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

#[test]
fn a_recorder_answers_what_is_asked_in_it() {
    let recorder = Recorder::new()
        .answer("go on?", "y")
        .answer("which version?", "")
        .answer("password?", "hunter2");

    let step = recorder.step("publishing");
    assert!(step.confirm("go on?", INSTEAD).ask().unwrap());

    let version = step.input("which version?", INSTEAD).default("1.8.3");
    assert_eq!(version.ask().unwrap(), "1.8.3");

    let _terminal = step.interactive();
    let mut asking = pin!(step.secret("password?", INSTEAD).ask_async());
    let asked = asking
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));
    assert!(matches!(asked, Poll::Ready(Ok(password)) if password == "hunter2"));

    let late = step.confirm("go on?", INSTEAD);
    step.ok();
    let error = late.ask().unwrap_err();
    assert_eq!(error.to_string(), "cannot ask in something which is over");
    assert!(!error.is_interrupted());

    let outside = Scope::clone(&recorder);
    let described = recorder.end();
    let asked = ["go on?", "which version?", "password?"];
    assert_eq!(described.task("publishing").questions(), asked);

    // Not even one outside of any task can ask after that.
    assert!(outside.is_over());
    let error = outside.confirm("go on?", INSTEAD).ask().unwrap_err();
    assert!(error.is_interrupted());
}

#[test]
fn whether_a_recorder_can_ask() {
    assert!(!Recorder::new().can_ask());
    assert!(Recorder::new().attended().can_ask());

    let recorder = Recorder::new().answer("go on?", "y");
    assert!(recorder.can_ask());

    let step = recorder.step("publishing");
    let inside = Scope::clone(&step);
    assert!(inside.can_ask());
    step.ok();
    assert!(!inside.can_ask());

    let outside = Scope::clone(&recorder);
    drop(recorder.end());
    assert!(!outside.can_ask());
}

#[test]
fn nobody_answering_is_told_apart_from_the_end_of_the_input() {
    let error = Recorder::new()
        .confirm("go on?", INSTEAD)
        .ask()
        .unwrap_err();
    assert_eq!(error.to_string(), "cannot ask without a terminal");
    assert!(error.is_unanswered());

    let recorder = Recorder::new().answer("go on?", "y");
    assert!(recorder.confirm("go on?", INSTEAD).ask().unwrap());
    let error = recorder.confirm("go on?", INSTEAD).ask().unwrap_err();
    assert_eq!(error.to_string(), "there was no answer");
    assert!(error.is_unanswered());
}

#[test]
fn asking_with_a_fallback() {
    for recorder in [Recorder::new(), Recorder::new().attended()] {
        let step = recorder.step("publishing");
        assert!(step.confirm("go on?", INSTEAD).ask_or(true).unwrap());

        let version = step.input("which version?", "pass `--version`");
        assert_eq!(version.ask_or("1.8.3").unwrap(), "1.8.3");
        step.ok();

        let described = recorder.end();
        let task = described.task("publishing");
        assert_eq!(task.hints(), [INSTEAD, "pass `--version`"]);
    }

    let recorder = Recorder::new()
        .answer("go on?", "n")
        .answer("which version?", "2.0.0");

    assert!(!recorder.confirm("go on?", INSTEAD).ask_or(true).unwrap());
    let version = recorder.input("which version?", INSTEAD);
    assert_eq!(version.ask_or("1.8.3").unwrap(), "2.0.0");
    assert!(recorder.end().hints().is_empty());
}

#[test]
fn trying_to_ask_tells_that_nobody_answered() {
    for recorder in [Recorder::new(), Recorder::new().attended()] {
        let step = recorder.step("publishing");
        let question = step.confirm("go on?", INSTEAD).default_yes();
        assert_eq!(question.try_ask().unwrap(), None);

        let version = step.input("which version?", "pass `--version`");
        assert_eq!(version.default("1.8.3").try_ask().unwrap(), None);
        step.ok();

        let described = recorder.end();
        let task = described.task("publishing");
        assert_eq!(task.hints(), [INSTEAD, "pass `--version`"]);
    }

    let recorder = Recorder::new()
        .answer("go on?", "n")
        .answer("which version?", "");

    let question = recorder.confirm("go on?", INSTEAD);
    assert_eq!(question.try_ask().unwrap(), Some(false));
    let version = recorder.input("which version?", INSTEAD).default("1.8.3");
    assert_eq!(version.try_ask().unwrap().as_deref(), Some("1.8.3"));
    assert!(recorder.end().hints().is_empty());
}

#[test]
fn trying_to_ask_still_fails_where_it_has_to() {
    let recorder = Recorder::new().attended();
    let step = recorder.step("publishing");
    let late = step.confirm("go on?", INSTEAD);
    step.ok();
    let error = late.try_ask().unwrap_err();
    assert_eq!(error.to_string(), "cannot ask in something which is over");

    let outside = Scope::clone(&recorder);
    recorder.interrupt().set();
    let error = outside
        .input("which version?", INSTEAD)
        .try_ask()
        .unwrap_err();
    assert!(error.is_interrupted());
    assert!(recorder.end().hints().is_empty());
}

#[test]
fn trying_to_ask_in_a_future() {
    let ((), described) = record(|scope| {
        let mut asking = pin!(scope.confirm("go on?", INSTEAD).try_ask_async());

        let Poll::Ready(answer) = asking
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("it waits for an answer");
        };

        assert_eq!(answer.unwrap(), None);

        let mut asking = pin!(scope.input("which version?", INSTEAD).try_ask_async());

        let Poll::Ready(answer) = asking
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("it waits for an answer");
        };

        assert_eq!(answer.unwrap(), None);
    });

    assert_eq!(described.hints(), [INSTEAD, INSTEAD]);
}

#[test]
fn asking_with_a_fallback_still_fails_where_it_has_to() {
    let recorder = Recorder::new();
    let step = recorder.step("publishing");
    let late = step.confirm("go on?", INSTEAD);
    step.ok();
    let error = late.ask_or(true).unwrap_err();
    assert_eq!(error.to_string(), "cannot ask in something which is over");

    let outside = Scope::clone(&recorder);
    recorder.interrupt().set();
    let error = outside
        .input("which version?", INSTEAD)
        .ask_or("1.8.3")
        .unwrap_err();
    assert!(error.is_interrupted());
}

#[test]
fn asking_with_a_fallback_in_a_future() {
    let ((), described) = record(|scope| {
        let mut asking = pin!(scope.confirm("go on?", INSTEAD).ask_or_async(true));

        let Poll::Ready(answer) = asking
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("it waits for an answer");
        };

        assert!(answer.unwrap());

        let mut asking = pin!(scope.input("which version?", INSTEAD).ask_or_async("1.8.3"));

        let Poll::Ready(answer) = asking
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("it waits for an answer");
        };

        assert_eq!(answer.unwrap(), "1.8.3");
    });

    assert_eq!(described.hints(), [INSTEAD, INSTEAD]);
}
