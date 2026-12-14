//! Has a process of its own, since no other test may set a subscriber in it.

use std::io;
use std::sync::Barrier;

use fanfare::testing::Recorder;
use tracing::dispatcher;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::Registry;

/// `tracing` is faster for as long as no thread has a subscriber of its own,
/// which shows in that its dispatcher can be asked for while it is in use.
fn is_only_global() -> bool {
    dispatcher::get_default(|_| dispatcher::get_default(|d| d.is::<Registry>()))
}

/// The same, as seen by each of two threads which run tasks.
fn is_only_global_in_tasks() -> Vec<bool> {
    let barrier = Barrier::new(2);

    let outcomes =
        Recorder::new()
            .parallel("group")
            .at_once(2)
            .run([("a", ()), ("b", ())], |_, ()| {
                barrier.wait();
                let is_only_global = is_only_global();
                barrier.wait();
                io::Result::Ok(is_only_global)
            });

    outcomes.into_result().unwrap()
}

#[test]
fn parallel_leaves_a_global_subscriber_alone() {
    dispatcher::set_global_default(Registry::default().into()).unwrap();

    assert!(is_only_global());
    assert_eq!(is_only_global_in_tasks(), [true; 2]);

    // This is what it looks like otherwise.
    dispatcher::with_default(&NoSubscriber::new().into(), || {
        assert!(!is_only_global());
        assert_eq!(is_only_global_in_tasks(), [false; 2]);
    });
}
