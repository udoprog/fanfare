//! Has a process of its own, since another test could have a subscriber too.

use std::thread;

use fanfare::testing::Recorder;
use tracing_subscriber::prelude::*;

/// The first thread to get to an event or a span decides whether it is of
/// interest, if `tracing` knows of a single dispatcher.
#[test]
fn logged_first_by_a_thread_without_a_subscriber() {
    let recorder = Recorder::new();
    let step = recorder.step("updating");
    let log = || step.span().in_scope(|| tracing::trace!("shared"));
    let subscriber = tracing_subscriber::registry().with(recorder.log_layer());

    tracing::subscriber::with_default(subscriber, || {
        thread::scope(|scope| {
            scope.spawn(log);
        });

        log();
    });

    step.ok();
    let described = recorder.end();
    assert_eq!(described.logs().len(), 1);
    assert_eq!(described.task("updating").logs().len(), 1);
}
