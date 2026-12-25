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
fn reserve(output: &str) -> R<File> {
    match OpenOptions::new().write(true).create_new(true).open(output) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(exists(output)),
        Err(e) => Err(write_failed(e)),
    }
}

/// Whether a file has more than one name.
fn has_second_name(file: &File) -> bool {
    #[cfg(unix)]
    return file.metadata().is_ok_and(|m| std::os::unix::fs::MetadataExt::nlink(&m) > 1);
    #[cfg(not(unix))]
    return { file; false };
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
                // Windows says that permission is missing while a file with this name is
                // being deleted. Another thread can do that, or a computer that shares
                // the folder and has a process with the same number.
                Err(e) if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::PermissionDenied) && number < 100 => number += 1,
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

    /// Like `put_in_place` without `overwrite`, but nobody ever sees the name with less
    /// than the whole content. Fails on a drive that cannot do this.
    pub fn put_at_once(self, output: &str) -> R<()> {
        self.link(output, |from, to| std::fs::hard_link(from, to))
    }

    fn link(self, output: &str, link: impl Fn(&str, &str) -> io::Result<()>) -> R<()> {
        self.file.sync_all().map_err(write_failed)?;
        match self.name(output, link) {
            Ok(true) => Ok(()),
            Ok(false) => Err(exists(output)),
            Err(e) => {
                let message = format!("{output}: this drive cannot give a complete file its name in one operation ({e}); choose a folder on another drive");
                Err(PErr::new("io_error", "write_failed", message))
            }
        }
    }

    /// Give the file a second name. False if anything has that name.
    fn name(&self, output: &str, link: impl Fn(&str, &str) -> io::Result<()>) -> io::Result<bool> {
        match link(&self.path, output) {
            // A network drive can repeat a request whose answer was lost, and
            // then finds the name that the first one has given.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(has_second_name(&self.file)),
            result => result.map(|()| true),
        }
    }

    /// `link` gives a file a second name, unless anything has that name.
    fn put(self, output: &str, overwrite: bool, link: impl Fn(&str, &str) -> io::Result<()>) -> R<()> {
        self.file.sync_all().map_err(write_failed)?;
        if overwrite {
            return self.rename(output);
        }
        match self.name(output, link) {
            Ok(false) => Err(exists(output)),
            Err(_) => {
                // Some file systems know no second names, for example exFAT.
                let reserved = reserve(output)?;
                self.replace(output, reserved)
            }
            Ok(true) => {
                // The first name goes with `self`. A program that watches the
                // folder waits for a file that is renamed, or closed after
                // writing. A second name is neither.
                let _ = OpenOptions::new().write(true).open(output);
                Ok(())
            }
        }
    }

    /// Replace the empty file that has taken the name of the output, but not
    /// what another program has put there since.
    fn replace(self, output: &str, reserved: File) -> R<()> {
        let is_empty = || std::fs::symlink_metadata(output).map_or(true, |m| m.len() == 0);
        if !is_empty() {
            return Err(exists(output));
        }
        // For a program that watches the folder, closing the file says that it
        // is complete. Windows does not replace an open file.
        let reserved = (!cfg!(windows)).then_some(reserved);
        let result = self.rename(output);
        if result.is_err() && is_empty() {
            let _ = std::fs::remove_file(output);
        }
        drop(reserved);
        result
    }

    fn rename(mut self, output: &str) -> R<()> {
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

    /// All threads want the same name, which is there one moment and gone the next.
    #[test]
    fn temporary_files_do_not_get_in_each_others_way() {
        let folder = new_folder("temporary");
        let output = folder.join("out").to_string_lossy().into_owned();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| (0..500).for_each(|_| drop(Temporary::containing(&output, b"x").unwrap())));
            }
        });
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn a_name_is_given_at_once_or_not_at_all() {
        let folder = new_folder("strictly");
        let output = folder.join("out").to_string_lossy().into_owned();
        let new = || Temporary::containing(&output, b"all").unwrap();
        let error = new().link(&output, has_no_second_names).err().unwrap();
        assert_eq!(error.code, "write_failed");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        new().put_at_once(&output).unwrap();
        assert_eq!(new().put_at_once(&output).err().unwrap().code, "output_exists");
        assert_eq!(new().link(&output, has_no_second_names).err().unwrap().code, "write_failed");
        assert_eq!(std::fs::read(&output).unwrap(), b"all");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::remove_dir_all(&folder).unwrap();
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
    fn what_another_program_puts_in_place_of_the_empty_file_stays() {
        let folder = new_folder("replaced");
        let output = folder.join("out").to_string_lossy().into_owned();
        let temporary = Temporary::containing(&output, b"content").unwrap();
        let reserved = reserve(&output).unwrap();
        Temporary::containing(&output, b"other").unwrap().put_in_place(&output, true).unwrap();
        assert_eq!(temporary.replace(&output, reserved).unwrap_err().code, "output_exists");
        assert_eq!(std::fs::read(&output).unwrap(), b"other");
        std::fs::remove_file(&output).unwrap();
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_name_that_was_given_in_spite_of_an_error_counts() {
        let folder = new_folder("repeated");
        let output = folder.join("out").to_string_lossy().into_owned();
        let link_twice = |from: &str, to: &str| std::fs::hard_link(from, to).and_then(|_| std::fs::hard_link(from, to));
        Temporary::containing(&output, b"content").unwrap().put(&output, false, link_twice).unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"content");
        std::fs::remove_file(&output).unwrap();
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
