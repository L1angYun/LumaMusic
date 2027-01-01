//! Read-only local probe. A failure on one file does not hide later results.
#![forbid(unsafe_code)]

use luma_codec::{CodecError, probe};
use std::{
    env,
    fs::File,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

fn inspect(path: &Path, out: &mut impl Write) -> Result<(), CodecError> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let report = probe::inspect_reader(&mut file, Some(size))?;
    writeln!(
        out,
        "file={:?} bytes={size}",
        path.file_name().unwrap_or_default()
    )?;
    write!(out, "{report}")?;
    Ok(())
}

fn main() -> ExitCode {
    let files = env::args_os().skip(1);
    if files.len() == 0 {
        eprintln!("Usage: luma-probe <file.mp4|file.ac4|file.dts> [...]");
        return ExitCode::from(2);
    }
    let mut out = io::stdout().lock();
    let mut status = ExitCode::SUCCESS;
    for file in files {
        let path = Path::new(&file);
        if let Err(error) = inspect(path, &mut out) {
            eprintln!("{:?}: {error}", path.file_name().unwrap_or_default());
            status = ExitCode::FAILURE;
        }
    }
    status
}
