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
mod output;
mod parallel;
mod prompt;
mod render;
mod report;
#[allow(dead_code)]
mod settings;
mod terminal;
mod testing;
mod watch;

pub use self::error::Error;
pub use self::log::LogLayer;
pub use self::settings::{Accent, ColorChoice, Flags};
