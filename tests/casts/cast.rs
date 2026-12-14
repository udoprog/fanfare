//! The runs of the example applications which are shown somewhere.

use std::process::ExitCode;

use clap::Parser;

use crate::simulation::{self, Screen, Written};

// NB: `main` takes the arguments of the process, so `run` is used instead.
#[allow(dead_code)]
#[path = "../../examples/ask.rs"]
mod ask;
#[allow(dead_code)]
#[path = "../../examples/check.rs"]
mod check;
#[allow(dead_code)]
#[path = "../../examples/deploy.rs"]
mod deploy;
#[allow(dead_code)]
#[path = "../../examples/deploy_all.rs"]
mod deploy_all;
#[allow(dead_code)]
#[path = "../../examples/download.rs"]
mod download;
#[allow(dead_code)]
#[path = "../../examples/logs.rs"]
mod logs;
#[allow(dead_code)]
#[path = "../../examples/results.rs"]
mod results;
#[allow(dead_code)]
#[path = "../../examples/serve.rs"]
mod serve;
#[allow(dead_code)]
mod start {
    include!("../../examples/start.rs");

    pub fn run() -> ExitCode {
        main()
    }
}

const TERMINAL: Screen = Screen {
    columns: 80,
    rows: 24,
    is_terminal: true,
};

/// About what a phone has room for.
const NARROW: Screen = Screen {
    columns: 44,
    ..TERMINAL
};

/// Plain output, as in the log of a CI job.
const PLAIN: Screen = Screen {
    is_terminal: false,
    ..TERMINAL
};

impl Screen {
    const fn columns(self, columns: u16) -> Self {
        Self { columns, ..self }
    }

    const fn rows(self, rows: u16) -> Self {
        Self { rows, ..self }
    }
}

pub struct Cast {
    pub name: &'static str,
    /// The exit code the example ends with.
    code: u8,
    run: fn() -> (ExitCode, Written),
}

impl Cast {
    /// Run the example, and give what it wrote.
    pub fn make(&self) -> Written {
        let (code, written) = (self.run)();
        assert_eq!(code, ExitCode::from(self.code), "{}", self.name);
        written
    }
}

macro_rules! cast {
    ($name:literal, $screen:expr, $example:ident $($arg:literal)*, $code:literal) => {
        Cast {
            name: $name,
            code: $code,
            run: || {
                let args = $example::Args::parse_from(["ship", $($arg),*]);
                simulation::run($screen, || $example::run(args))
            },
        }
    };
}

/// Those on the site.
pub const CASTS: [Cast; 15] = [
    cast!("check", TERMINAL, check, 1),
    // Two of them fit next to each other.
    cast!("deploy", TERMINAL.columns(64).rows(14), deploy, 0),
    cast!("deploy_narrow", NARROW.rows(16), deploy, 0),
    cast!("deploy_plain", PLAIN.columns(64).rows(14), deploy, 0),
    cast!("deploy_plain_narrow", PLAIN.columns(44).rows(16), deploy, 0),
    cast!("deploy_all", TERMINAL, deploy_all, 1),
    cast!("deploy_all_narrow", NARROW, deploy_all, 1),
    cast!("deploy_all_plain", PLAIN, deploy_all, 1),
    Cast {
        name: "download",
        code: 0,
        run: || {
            let args = download::Args::parse_from(["ship"]);
            simulation::run_async(TERMINAL, download::run(args))
        },
    },
    cast!("logs", TERMINAL, logs, 0),
    cast!("results_diff", TERMINAL.rows(11), results "diff", 0),
    cast!("results_diff_narrow", NARROW.rows(11), results "diff", 0),
    cast!("results_table", TERMINAL, results "table", 0),
    cast!("serve", TERMINAL.rows(11), serve, 0),
    cast!("serve_narrow", NARROW.rows(15), serve, 0),
];

/// Those which only the manual has the output of.
#[allow(dead_code)]
pub const MANUAL: [Cast; 12] = [
    Cast {
        name: "start",
        code: 0,
        run: || simulation::run(TERMINAL, start::run),
    },
    Cast {
        name: "start_plain",
        code: 0,
        run: || simulation::run(PLAIN, start::run),
    },
    Cast {
        name: "ask",
        code: 1,
        run: || {
            let args = ask::Args::parse_from(["ship"]);
            simulation::run_async(PLAIN, ask::run(args))
        },
    },
    cast!("check_plain", PLAIN, check, 1),
    cast!("deploy_verbose", PLAIN, deploy "--verbose", 0),
    cast!("deploy_all_quiet", PLAIN, deploy_all "--quiet", 1),
    cast!("logs_plain", PLAIN, logs, 0),
    cast!("logs_debug", PLAIN, logs "--debug", 0),
    cast!("results_list", PLAIN, results "list", 0),
    cast!("results_table", PLAIN, results "table", 0),
    cast!("results_diff", PLAIN, results "diff", 0),
    cast!("serve_plain", PLAIN, serve, 0),
];
