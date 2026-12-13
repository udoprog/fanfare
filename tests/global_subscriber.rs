//! Has a process of its own, since no other test may set a subscriber in it.

use tracing::dispatcher;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::Registry;

/// `tracing` is faster for as long as no thread has a subscriber of its own,
/// which shows in that its dispatcher can be asked for while it is in use.
fn is_only_global() -> bool {
    dispatcher::get_default(|_| dispatcher::get_default(|d| d.is::<Registry>()))
}

#[test]
fn inherit_leaves_a_global_subscriber_alone() {
    // Not there yet, so that it must not be hidden by what is inherited.
    let before = fanfare::inherit(is_only_global);

    dispatcher::set_global_default(Registry::default().into()).unwrap();

    assert!(is_only_global());
    assert!(before());
    assert!(fanfare::inherit(is_only_global)());

    // This is what it looks like otherwise.
    dispatcher::with_default(&NoSubscriber::new().into(), || assert!(!is_only_global()));
}
