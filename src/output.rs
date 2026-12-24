//! Writing an output: into a new file first, which gets the name of the output
//! only when it is complete and checked. The rules are those of the movie model
//! specification, §5.6.

use crate::{PErr, R};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{absolute, Path};

pub fn write_failed(e: std::io::Error) -> PErr {
    PErr::new("io_error", "write_failed", format!("failed to write the output: {e}"))
}

fn is_same_file(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => absolute(a).ok().zip(absolute(b).ok()).map_or(a == b, |(a, b)| a == b),
    }
}

/// Refuse an output that is one of the inputs.
pub fn differs_from<S: AsRef<str>>(output: &str, inputs: &[S]) -> R<()> {
    match inputs.iter().any(|input| is_same_file(input.as_ref(), output)) {
        true => Err(PErr::new("io_error", "output_is_input", "output path must differ from input path")),
        false => Ok(()),
    }
}

/// Refuse an output that exists.
pub fn is_free(output: &str) -> R<()> {
    match Path::new(output).exists() {
        true => Err(PErr::new("io_error", "output_exists", format!("output file already exists: {output}"))),
        false => Ok(()),
    }
}

/// A new file next to the output. It is deleted unless it is put in its place.
pub struct Temporary {
    pub path: String,
    pub file: File,
}

impl Temporary {
    pub fn create(output: &str) -> R<Temporary> {
        let mut number = 0;
        loop {
            let suffix = if number == 0 { String::new() } else { format!("-{number}") };
            let path = format!("{output}.{}{suffix}.part", std::process::id());
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Temporary { path, file }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists && number < 1000 => number += 1,
                Err(e) => return Err(write_failed(e)),
            }
        }
    }

    /// A new file with this content.
    pub fn containing(output: &str, content: &[u8]) -> R<Temporary> {
        let mut temporary = Temporary::create(output)?;
        temporary.file.write_all(content).map_err(write_failed)?;
        Ok(temporary)
    }

    pub fn put_in_place(mut self, output: &str, overwrite: bool) -> R<()> {
        self.file.sync_all().map_err(write_failed)?;
        if !overwrite {
            is_free(output)?;
        }
        std::fs::rename(&self.path, output).map_err(write_failed)?;
        self.path.clear();
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.path.is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
