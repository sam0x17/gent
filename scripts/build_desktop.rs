// rustc --edition 2024 scripts/build_desktop.rs -o /tmp/gent-build-desktop
#[path = "../crates/gent-link/src/desktop_build.rs"]
mod desktop_build;

use std::{env, io, path::Path};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [op, source, dest] if op == "stage" => {
            desktop_build::stage(Path::new(source), Path::new(dest))
        }
        [op, source, work, target, revision] if op == "build" => {
            let artifact =
                desktop_build::build(Path::new(source), Path::new(work), target, revision)?;
            println!("{}", artifact.display());
            Ok(())
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: build_desktop stage <source> <new-directory> | build <source> <work-directory> <target-triple> <revision>",
        )),
    }
}
