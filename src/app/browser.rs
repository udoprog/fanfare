//! Stands in for `native.rs` where there is no terminal, clock, thread or
//! signal.

use std::env;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::Outside;
use super::presenter::Presenter;
use crate::log::{self, Filter};
use crate::model::Current;
use crate::settings::Terminals;

pub(super) fn outside() -> Outside {
    Outside {
        terminals: Terminals {
            stdout: false,
            stderr: false,
        },
        env: Box::new(|name| env::var_os(name)),
        // NB: The clock of the standard library panics in a browser.
        clock: Box::new(|| Duration::ZERO),
        stderr_size: Box::new(|| None),
        stdout_size: Box::new(|| None),
        stderr: Box::new(io::stderr()),
        stdout: Box::new(io::stdout()),
        keyboard: None,
        host: None,
    }
}

pub(super) struct Installed;

pub(super) fn install(presenter: &Arc<Presenter>, filter: Option<Filter>) -> Installed {
    Current::set_default(presenter);

    if let Some(filter) = filter {
        // NB: As in `native.rs`.
        _ = log::install(filter, Arc::downgrade(presenter) as _);
    }

    Installed
}
