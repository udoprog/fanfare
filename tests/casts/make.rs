//! Makes the casts on the site, which show what the example applications do.
//!
//! ```sh
//! cargo run --all-features --example casts
//! ```

mod cast;
mod simulation;

use std::fs;
use std::io;
use std::path::Path;

use self::cast::CASTS;

fn main() -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("site/casts");

    for cast in CASTS {
        let path = dir.join(cast.name).with_extension("cast");
        let text = cast.make().cast();
        fs::write(&path, &text)?;
        println!("{} ({} bytes)", path.display(), text.len());
    }

    Ok(())
}
