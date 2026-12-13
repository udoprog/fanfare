//! [<img alt="github" src="https://img.shields.io/badge/github-udoprog/fanfare-8da0cb?style=for-the-badge&logo=github" height="20">](https://github.com/udoprog/fanfare)
//! [<img alt="crates.io" src="https://img.shields.io/crates/v/fanfare.svg?style=for-the-badge&color=fc8d62&logo=rust" height="20">](https://crates.io/crates/fanfare)
//! [<img alt="docs.rs" src="https://img.shields.io/badge/docs.rs-fanfare-66c2a5?style=for-the-badge&logoColor=white&logo=data:image/svg+xml;base64,PHN2ZyByb2xlPSJpbWciIHhtbG5zPSJodHRwOi8vd3d3LnczLm9yZy8yMDAwL3N2ZyIgdmlld0JveD0iMCAwIDUxMiA1MTIiPjxwYXRoIGZpbGw9IiNmNWY1ZjUiIGQ9Ik00ODguNiAyNTAuMkwzOTIgMjE0VjEwNS41YzAtMTUtOS4zLTI4LjQtMjMuNC0zMy43bC0xMDAtMzcuNWMtOC4xLTMuMS0xNy4xLTMuMS0yNS4zIDBsLTEwMCAzNy41Yy0xNC4xIDUuMy0yMy40IDE4LjctMjMuNCAzMy43VjIxNGwtOTYuNiAzNi4yQzkuMyAyNTUuNSAwIDI2OC45IDAgMjgzLjlWMzk0YzAgMTMuNiA3LjcgMjYuMSAxOS45IDMyLjJsMTAwIDUwYzEwLjEgNS4xIDIyLjEgNS4xIDMyLjIgMGwxMDMuOS01MiAxMDMuOSA1MmMxMC4xIDUuMSAyMi4xIDUuMSAzMi4yIDBsMTAwLTUwYzEyLjItNi4xIDE5LjktMTguNiAxOS45LTMyLjJWMjgzLjljMC0xNS05LjMtMjguNC0yMy40LTMzLjd6TTM1OCAyMTQuOGwtODUgMzEuOXYtNjguMmw4NS0zN3Y3My4zek0xNTQgMTA0LjFsMTAyLTM4LjIgMTAyIDM4LjJ2LjZsLTEwMiA0MS40LTEwMi00MS40di0uNnptODQgMjkxLjFsLTg1IDQyLjV2LTc5LjFsODUtMzguOHY3NS40em0wLTExMmwtMTAyIDQxLjQtMTAyLTQxLjR2LS42bDEwMi0zOC4yIDEwMiAzOC4ydi42em0yNDAgMTEybC04NSA0Mi41di03OS4xbDg1LTM4Ljh2NzUuNHptMC0xMTJsLTEwMiA0MS40LTEwMi00MS40di0uNmwxMDItMzguMiAxMDIgMzguMnYuNnoiPjwvcGF0aD48L3N2Zz4K" height="20">](https://docs.rs/fanfare)
//! [<img alt="manual" src="https://img.shields.io/badge/manual-fanfare-b01e4f?style=for-the-badge&logo=mdbook&logoColor=white" height="20">](https://udoprog.github.io/fanfare/#/manual/)
//!
//! An opinionated framework for command-line applications that show what they
//! are doing.

mod app;
mod describe;
mod diagnostic;
mod error;
#[allow(dead_code)]
mod line;
#[allow(dead_code)]
mod log;
#[allow(dead_code)]
mod model;
#[allow(dead_code)]
mod output;
#[allow(dead_code)]
mod parallel;
mod prompt;
#[allow(dead_code)]
mod render;
mod report;
#[allow(dead_code)]
mod settings;
#[allow(dead_code)]
mod terminal;
pub mod testing;
mod watch;

pub use self::describe::{
    Group, Step, Task, activity, hint, inherit, inherit_async, output, progress, progress_bytes,
    result, skip, step, step_async, warning,
};
pub use self::diagnostic::{Diagnostic, Severity};
pub use self::error::Error;
pub use self::log::LogLayer;
pub use self::output::{Cell, Diff, List, Table};
pub use self::parallel::{Interrupt, Outcome, Outcomes, Parallel};
pub use self::report::{AnyError, Errors, Report};
pub use self::settings::{Accent, ColorChoice, Flags};
pub use self::watch::Watch;
