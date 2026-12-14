// The application which the manual starts with, where all but this is shown:
//
//     cargo run --example start

use std::io;
use std::process::ExitCode;
use std::time::Duration;

use fanfare::{App, Scope};

const LAYERS: usize = 5;

fn main() -> ExitCode {
    let app = App::builder("ship").start();
    app.run(|scope| scope.step("deploy web").run(deploy))
}

fn deploy(scope: &Scope) -> io::Result<()> {
    scope.step("uploading").run(upload)?;
    scope.step("migrating").skip("no database");
    scope.result("https://web.example.com");
    Ok(())
}

fn upload(scope: &Scope) -> io::Result<()> {
    for layer in 0..LAYERS {
        scope.progress(layer, LAYERS);
        work(scope);
    }

    scope.result(format_args!("{LAYERS} layers"));
    Ok(())
}

/// Stands in for the actual work.
fn work(scope: &Scope) {
    scope.interrupt().wait_timeout(Duration::from_millis(300));
}
