//! Writing an output: into a new file first, which gets the name of the output
//! only when it is complete and checked. The rules are those of the movie model
//! specification, §5.6.

use crate::{PErr, R};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::absolute;

pub fn write_failed(e: io::Error) -> PErr {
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

fn exists(output: &str) -> PErr {
    PErr::new("io_error", "output_exists", format!("output file already exists: {output}"))
}

/// Refuse an output that exists. Another program can still create it later, so
/// [`Temporary::put_in_place`] finds out again.
pub fn is_free(output: &str) -> R<()> {
    // A link that leads nowhere has the name as well.
    match std::fs::symlink_metadata(output) {
        Ok(_) => Err(exists(output)),
        Err(_) => Ok(()),
    }
}

/// Take the name of the output with an empty file, if nothing has it.
fn reserve(output: &str) -> R<()> {
    match OpenOptions::new().write(true).create_new(true).open(output) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(exists(output)),
        Err(e) => Err(write_failed(e)),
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

    /// Give the file the name of the output. Without `overwrite`, this fails if
    /// anything has the name. The check and the naming are one operation then: of
    /// several programs that want the name at the same time, one gets it.
    pub fn put_in_place(self, output: &str, overwrite: bool) -> R<()> {
        self.put(output, overwrite, |from, to| std::fs::hard_link(from, to))
    }

    /// `link` gives a file a second name, unless anything has that name.
    fn put(mut self, output: &str, overwrite: bool, link: impl Fn(&str, &str) -> io::Result<()>) -> R<()> {
        self.file.sync_all().map_err(write_failed)?;
        if !overwrite {
            match link(&self.path, output) {
                Ok(()) => {
                    // The first name goes with `self`. A program that watches the
                    // folder waits for a file that is renamed, or closed after
                    // writing. A second name is neither.
                    let _ = OpenOptions::new().write(true).open(output);
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(exists(output)),
                // Some file systems know no second names, for example exFAT.
                Err(_) => reserve(output)?,
            }
        }
        if let Err(e) = std::fs::rename(&self.path, output) {
            if !overwrite {
                let _ = std::fs::remove_file(output);
            }
            return Err(write_failed(e));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Barrier;

    fn has_no_second_names(_: &str, _: &str) -> io::Result<()> {
        Err(ErrorKind::Unsupported.into())
    }

    fn new_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("omva-{name}-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    /// Several threads put a file of their own in the same place at the same time.
    /// Returns which of them succeeded, with the content of the output.
    fn at_once(
        folder: &Path,
        overwrite: bool,
        link: impl Fn(&str, &str) -> io::Result<()> + Copy + Sync,
    ) -> (Vec<u8>, Vec<u8>) {
        const THREADS: u8 = 6;
        let output = folder.join("out").to_string_lossy().into_owned();
        let start = Barrier::new(THREADS as usize);
        let run = |number: u8| {
            let temporary = Temporary::containing(&output, &[number; 1000]).unwrap();
            start.wait();
            match temporary.put(&output, overwrite, link) {
                Ok(()) => Some(number),
                Err(e) => {
                    assert_eq!((&e.category[..], &e.code[..]), ("io_error", "output_exists"), "{}", e.message);
                    None
                }
            }
        };
        let succeeded = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..THREADS).map(|number| scope.spawn(move || run(number))).collect();
            threads.into_iter().filter_map(|thread| thread.join().unwrap()).collect()
        });
        let names: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["out"]);
        let content = std::fs::read(&output).unwrap();
        std::fs::remove_file(&output).unwrap();
        (succeeded, content)
    }

    #[test]
    fn one_of_several_programs_gets_the_name_and_the_others_learn_of_it() {
        let folder = new_folder("at-once");
        for _ in 0..200 {
            for (succeeded, content) in [
                at_once(&folder, false, |from, to| std::fs::hard_link(from, to)),
                at_once(&folder, false, has_no_second_names),
            ] {
                assert_eq!(succeeded.len(), 1);
                assert_eq!(content, [succeeded[0]; 1000]);
            }
        }
        // Whoever may overwrite succeeds, and one of the files is there as a whole.
        let (succeeded, content) = at_once(&folder, true, |from, to| std::fs::hard_link(from, to));
        assert_eq!(succeeded.len(), 6);
        assert_eq!(content, [content[0]; 1000]);
        std::fs::remove_dir(&folder).unwrap();
    }
    #[test]
    fn a_file_that_cannot_get_the_name_leaves_nothing_behind() {
        let folder = new_folder("no-name");
        let output = folder.join("out").to_string_lossy().into_owned();
        let temporary = Temporary::containing(&output, b"content").unwrap();
        std::fs::remove_file(&temporary.path).unwrap();
        assert_eq!(temporary.put(&output, false, has_no_second_names).unwrap_err().code, "write_failed");
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_link_that_leads_nowhere_has_the_name() {
        let folder = new_folder("link");
        let output = folder.join("out").to_string_lossy().into_owned();
        std::os::unix::fs::symlink(folder.join("nowhere"), &output).unwrap();
        assert_eq!(is_free(&output).unwrap_err().code, "output_exists");
        let temporary = Temporary::containing(&output, b"content").unwrap();
        assert_eq!(temporary.put_in_place(&output, false).unwrap_err().code, "output_exists");
        std::fs::remove_file(&output).unwrap();
        std::fs::remove_dir(&folder).unwrap();
    }
}
