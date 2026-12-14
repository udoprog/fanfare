//! Stands in for `log.rs` without the `tracing01` feature, where nothing is logged.

use std::sync::Weak;

use crate::model::{Level, Sink};

/// There is none to connect.
pub(crate) enum LogLayer {}

impl LogLayer {
    pub(crate) fn connect(&self, _: Weak<dyn Sink>) {
        match *self {}
    }
}

pub(crate) struct Filter;

impl Filter {
    pub(crate) fn new(_: &[String], _: Level, _: Option<&str>) -> Self {
        Self
    }
}

#[derive(Default)]
pub(crate) struct Logs(());

pub(crate) struct Entered;

impl Logs {
    pub(crate) fn new(_: Filter, _: Weak<dyn Sink>) -> Self {
        Self(())
    }

    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub(crate) fn current() -> Self {
        Self(())
    }

    pub(crate) fn enter(&self) -> Entered {
        Entered
    }

    pub(crate) fn follow<F>(&self, future: F) -> F {
        future
    }
}

pub(crate) fn install(_: Filter, _: Weak<dyn Sink>) {}
