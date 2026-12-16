//! Stands in for `native.rs` where there is no terminal, clock, thread or
//! signal.

use std::env;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::presenter::Presenter;
use super::{EnvFn, Outside};
use crate::log::{self, Filter};
use crate::settings::Terminals;

pub(super) fn outside() -> Outside {
    let (env, terminals) = surroundings();

    Outside {
        terminals,
        env,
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

/// The environment, and which of the streams are terminals.
pub(super) fn surroundings() -> (Box<EnvFn>, Terminals) {
    let terminals = Terminals {
        stdout: false,
        stderr: false,
    };

    (Box::new(|name| env::var_os(name)), terminals)
}

pub(super) struct Installed;

pub(super) fn install(presenter: &Arc<Presenter>, filter: Option<Filter>) -> Installed {
    if let Some(filter) = filter {
        log::install(filter, Arc::downgrade(presenter) as _);
    }

    Installed
}
