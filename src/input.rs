//! Opening an input and reading parts of it. The rules are those of the probe
//! specification, §2.4.

use crate::{PErr, R};
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::Mutex;

/// Bytes that can be read at any position.
pub trait Source {
    fn length(&self) -> u64;

    /// Fill `into` with the bytes from the position `at` on. The caller asks
    /// for nothing behind the end.
    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()>;

    /// The bytes from `at` on, `most` of them or up to the end.
    fn bytes(&self, at: u64, most: usize) -> R<Vec<u8>> {
        let mut bytes = vec![0; self.length().saturating_sub(at).min(most as u64) as usize];
        self.read_at(at, &mut bytes)?;
        Ok(bytes)
    }
}

fn io_error(message: String) -> PErr {
    PErr::new("io_error", "io_error", message)
}

fn file_error(e: std::io::Error, path: &str) -> PErr {
    match e.kind() {
        ErrorKind::NotFound => PErr::new("io_error", "file_not_found", format!("file not found: {path}")),
        _ => io_error(format!("io error: {e}")),
    }
}

/// An opened input. Its length is the one it had when it was opened.
pub struct Input {
    /// Several threads can read at the same time. A file has only one position.
    file: Mutex<File>,
    length: u64,
}

impl Input {
    /// Open a regular file. Anything else is refused before it is opened: a
    /// pipe without a writer would block for ever.
    pub fn open(path: &str) -> R<Input> {
        let regular = |file: std::fs::Metadata| match file.is_file() {
            true => Ok(file.len()),
            false => Err(io_error(format!("not a regular file: {path}"))),
        };
        regular(std::fs::metadata(path).map_err(|e| file_error(e, path))?)?;
        let file = File::open(path).map_err(|e| file_error(e, path))?;
        let length = regular(file.metadata().map_err(|e| file_error(e, path))?)?;
        Ok(Input { file: Mutex::new(file), length })
    }

    /// The whole content.
    pub fn read_all(&self) -> R<Vec<u8>> {
        let mut bytes = Vec::new();
        let length = usize::try_from(self.length).ok().filter(|&length| bytes.try_reserve_exact(length).is_ok());
        let length = length.ok_or_else(|| io_error(format!("not enough memory for {} bytes", self.length)))?;
        bytes.resize(length, 0);
        self.read_at(0, &mut bytes)?;
        Ok(bytes)
    }
}

impl Source for Input {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(into)).map_err(|e| io_error(format!("io error: {e}")))
    }
}

impl Source for [u8] {
    fn length(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
        let at = at.min(self.length()) as usize;
        let part = self[at..].get(..into.len());
        into.copy_from_slice(part.ok_or_else(|| io_error("read behind the end of the data".to_string()))?);
        Ok(())
    }
}

impl<S: Source + ?Sized> Source for &S {
    fn length(&self) -> u64 {
        (**self).length()
    }

    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
        (**self).read_at(at, into)
    }
}

/// The content of the file at `path`, which has to be a regular file.
pub fn read_file(path: &str) -> R<Vec<u8>> {
    Input::open(path)?.read_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_regular_files_are_inputs() {
        let folder = std::env::temp_dir();
        let code = |path: &str| Input::open(path).err().map(|e| (e.code, e.message)).unwrap_or_default();
        let (kind, message) = code(folder.to_str().unwrap());
        assert_eq!(kind, "io_error");
        assert!(message.starts_with("not a regular file"), "{message}");
        assert_eq!(code(folder.join("omva-there-is-no-such-file").to_str().unwrap()).0, "file_not_found");
    }

    #[test]
    fn threads_do_not_disturb_each_other() {
        let path = std::env::temp_dir().join(format!("omva-input-{}", std::process::id()));
        let content: Vec<u8> = (0..1u32 << 14).flat_map(|n| n.to_be_bytes()).collect();
        std::fs::write(&path, &content).unwrap();
        let input = Input::open(path.to_str().unwrap()).unwrap();
        let read = |thread: usize| {
            let mut places = (0..4000).map(|n| (n * 8 + thread) * 7919 % content.len());
            places.all(|at| input.bytes(at as u64, 100).unwrap() == content[at..content.len().min(at + 100)])
        };
        let (input_is_right, others) = std::thread::scope(|scope| {
            let threads: Vec<_> = (1..4).map(|thread| scope.spawn(move || read(thread))).collect();
            (read(0), threads.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>())
        });
        std::fs::remove_file(&path).unwrap();
        assert!(input_is_right && others == [true; 3]);
    }

    #[test]
    fn a_slice_is_read_like_a_file() {
        let source: &[u8] = b"0123456789";
        let bytes = |at| Source::bytes(source, at, 4).unwrap();
        assert_eq!([bytes(3), bytes(8), bytes(11)], [&b"3456"[..], b"89", b""]);
        assert!(source.read_at(8, &mut [0; 3]).is_err());
    }
}
