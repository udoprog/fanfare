// The application which the manual starts with, where all but this is shown:
//
//     cargo run --example start

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use fanfare::{App, Interrupt};

const LAYERS: usize = 5;

fn main() -> ExitCode {
    let app = App::builder("ship").start();
    app.run(|_| fanfare::step("deploy web", deploy))
}

fn deploy() -> io::Result<()> {
    fanfare::step("uploading", upload)?;
    fanfare::skip("migrating", "no database");
    fanfare::result("https://web.example.com");
    Ok(())
}

fn upload() -> io::Result<()> {
    for layer in 0..LAYERS {
        fanfare::progress(layer, LAYERS);
        work();
    }

    fanfare::result(format_args!("{LAYERS} layers"));
    Ok(())
}

/// Stands in for the actual work.
fn work() {
    Interrupt::current().wait_timeout(Duration::from_millis(300));
}
