//! Which casts there are of the example applications.

use std::process::ExitCode;

use clap::Parser;

use crate::simulation::{self, Screen};

// NB: `main` takes the arguments of the process, so `run` is used instead.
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

pub struct Cast {
    pub name: &'static str,
    /// The exit code the example ends with.
    code: u8,
    run: fn() -> (ExitCode, String),
}

impl Cast {
    /// Run the example, and give what is in the file of the cast.
    pub fn make(&self) -> String {
        let (code, cast) = (self.run)();
        assert_eq!(code, ExitCode::from(self.code), "{}", self.name);
        cast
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

pub const CASTS: [Cast; 11] = [
    cast!("check", TERMINAL, check, 1),
    cast!("deploy", TERMINAL, deploy, 0),
    cast!("deploy_plain", PLAIN, deploy, 0),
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
    cast!("results_diff", TERMINAL, results "diff", 0),
    cast!("results_table", TERMINAL, results "table", 0),
    cast!("serve", TERMINAL, serve, 0),
];
