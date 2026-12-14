//! Stands in for `native.rs` when run in a [`Host`], which leaves the process
//! alone.

use std::io::{self, Write};
use std::sync::Arc;

use tracing_core::Dispatch;

use super::Outside;
use super::presenter::Presenter;
use crate::host::Host;
use crate::log::{self, Filter, LogLayer};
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

    let is_terminal = host.size().is_some();

    Outside {
        terminals: Terminals {
            stdout: is_terminal,
            stderr: is_terminal,
        },
        env: Box::new(|_| None),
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

/// Returns where what is logged by the run goes. Without a `filter`, that is up to
/// the application.
pub(super) fn install(
    host: &Arc<dyn Host>,
    presenter: &Arc<Presenter>,
    filter: Option<Filter>,
) -> Option<Dispatch> {
    let dispatch = filter.map(|filter| {
        let layer = LogLayer::new();
        layer.connect(Arc::downgrade(presenter) as _);
        log::forward_log();
        filter.into_dispatch(layer).0
    });

    // NB: The presenter has the host, which is free to keep this.
    let weak = Arc::downgrade(presenter);

    let redraw = move || {
        if let Some(presenter) = weak.upgrade() {
            presenter.tick();
        }
    };

    host.start(presenter.is_live(), Box::new(redraw));
    dispatch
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
