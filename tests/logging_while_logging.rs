//! Has a process of its own, since no other test may set a subscriber in it.

use std::fmt;

use fanfare::testing::Recorder;
use tracing_subscriber::prelude::*;

/// Logs itself whenever it is formatted.
struct Loud;

impl fmt::Debug for Loud {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        tracing::info!(value = ?self, "formatting");
        f.write_str("loud")
    }
}

/// `tracing` only keeps this from happening for the subscriber of a thread.
#[test]
fn value_which_logs_itself() {
    let recorder = Recorder::new();

    tracing_subscriber::registry()
        .with(recorder.log_layer())
        .init();

    tracing::info!(value = ?Loud, "first");
    tracing::info!("second");

    let described = recorder.end();
    let logs = described.logs();
    let messages = logs.iter().map(|log| log.message()).collect::<Vec<_>>();
    assert_eq!(messages, ["first", "second"]);
    assert_eq!(logs[0].field("value"), Some("loud"));
}
