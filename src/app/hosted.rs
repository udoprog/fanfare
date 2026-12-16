//! Stands in for `native.rs` when run in a [`Host`], which leaves the process
//! alone.

use std::io::{self, Write};
use std::sync::Arc;

use super::presenter::Presenter;
use super::{EnvFn, Outside};
use crate::host::Host;
use crate::log::{Filter, Logs};
use crate::model::Sink;
use crate::settings::Terminals;
use crate::terminal::Size;

pub(super) fn outside(host: &Arc<dyn Host>) -> Outside {
    let size = || {
        let host = host.clone();

        Box::new(move || {
            let (columns, rows) = host.size()?;
            Some(Size { columns, rows })
        })
    };

    let (env, terminals) = surroundings(host);

    Outside {
        terminals,
        env,
        clock: Box::new({
            let host = host.clone();
            move || host.now()
        }),
        stderr_size: size(),
        stdout_size: size(),
        stderr: Box::new(Writer(host.clone())),
        stdout: Box::new(Writer(host.clone())),
        keyboard: None,
        host: Some(host.clone()),
    }
}

/// A host has no environment, and its streams are terminals if it has a size.
pub(super) fn surroundings(host: &Arc<dyn Host>) -> (Box<EnvFn>, Terminals) {
    let is_terminal = host.size().is_some();

    let terminals = Terminals {
        stdout: is_terminal,
        stderr: is_terminal,
    };

    (Box::new(|_| None), terminals)
}

/// Returns where what is logged by the run goes. Without a `filter`, that is up to
/// the application.
pub(super) fn install(
    host: &Arc<dyn Host>,
    presenter: &Arc<Presenter>,
    filter: Option<Filter>,
) -> Logs {
    let logs = filter.map(|filter| Logs::new(filter, Arc::downgrade(presenter) as _));

    // NB: The presenter has the host, which is free to keep this.
    let weak = Arc::downgrade(presenter);

    let redraw = move || {
        if let Some(presenter) = weak.upgrade() {
            presenter.tick();
        }
    };

    host.start(presenter.is_live(), Box::new(redraw));
    logs.unwrap_or_default()
}

struct Writer(Arc<dyn Host>);

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
