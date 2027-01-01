//! Opening an input and reading parts of it. The rules are those of the probe
//! specification, §2.4.

use crate::{PErr, R};
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Arc, Mutex};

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

/// An opened input. The length of a file is the one it had when it was opened.
#[derive(Clone)]
pub struct Input {
    /// What the input consists of, one behind the other. None is empty.
    pieces: Vec<Piece>,
    length: u64,
}

/// A part of an input.
#[derive(Clone)]
struct Piece {
    /// Where it begins in the input.
    start: u64,
    length: u64,
    /// Where it begins in its origin.
    from: u64,
    origin: Origin,
}

#[derive(Clone)]
enum Origin {
    /// Several threads can read at the same time. A file has only one position.
    File(Arc<Mutex<File>>),
    Memory(Arc<[u8]>),
    /// Bytes that exist in no file as they are, and are put together when they are read.
    Made(Arc<dyn Source + Send + Sync>),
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
        Ok(Input::of(Origin::File(Arc::new(Mutex::new(file))), length))
    }

    /// The bytes that `source` puts together.
    pub fn made(source: Arc<dyn Source + Send + Sync>) -> Input {
        let length = source.length();
        Input::of(Origin::Made(source), length)
    }

    fn of(origin: Origin, length: u64) -> Input {
        let piece = Piece { start: 0, length, from: 0, origin };
        Input { pieces: Some(piece).filter(|_| length > 0).into_iter().collect(), length }
    }

    /// The bytes of `range`, which lies inside of this input, as another one.
    pub fn part(&self, range: Range<u64>) -> Input {
        let inside = |piece: &Piece| {
            let (start, end) = (piece.start.max(range.start), (piece.start + piece.length).min(range.end));
            let from = piece.from + start.saturating_sub(piece.start);
            (start < end).then(|| Piece { start: start - range.start, length: end - start, from, origin: piece.origin.clone() })
        };
        Input { pieces: self.pieces.iter().filter_map(inside).collect(), length: range.end - range.start }
    }

    /// The bytes of several inputs, one behind the other.
    pub fn joined(inputs: impl IntoIterator<Item = Input>) -> Input {
        let mut all = Input { pieces: Vec::new(), length: 0 };
        for input in inputs {
            let moved = |piece: Piece| Piece { start: all.length + piece.start, ..piece };
            all.pieces.extend(input.pieces.into_iter().map(moved));
            all.length += input.length;
        }
        all
    }

    /// The length that the file has now. `None` if it is none, or not a whole one.
    pub fn length_now(&self) -> R<Option<u64>> {
        let [Piece { origin: Origin::File(file), .. }] = &self.pieces[..] else { return Ok(None) };
        let file = file.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Some(file.metadata().map_err(|e| io_error(format!("io error: {e}")))?.len()))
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

impl From<Vec<u8>> for Input {
    fn from(bytes: Vec<u8>) -> Input {
        let length = bytes.len() as u64;
        Input::of(Origin::Memory(bytes.into()), length)
    }
}

impl Origin {
    fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
        match self {
            Origin::File(file) => {
                let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
                let read = file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(into));
                read.map_err(|e| io_error(format!("io error: {e}")))
            }
            Origin::Memory(bytes) => bytes[..].read_at(at, into),
            Origin::Made(source) => source.read_at(at, into),
        }
    }
}

impl Source for Input {
    fn length(&self) -> u64 {
        self.length
    }

    fn read_at(&self, mut at: u64, mut into: &mut [u8]) -> R<()> {
        let first = self.pieces.partition_point(|piece| piece.start + piece.length <= at);
        for piece in &self.pieces[first..] {
            let inside = at - piece.start;
            let count = (piece.length - inside).min(into.len() as u64);
            let (now, rest) = into.split_at_mut(count as usize);
            piece.origin.read_at(piece.from + inside, now)?;
            if rest.is_empty() {
                return Ok(());
            }
            (at, into) = (at + count, rest);
        }
        if into.is_empty() { Ok(()) } else { Err(io_error("read behind the end of the data".to_string())) }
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
    fn parts_of_inputs_are_read_like_a_file() {
        let path = std::env::temp_dir().join(format!("omva-parts-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        let file = Input::open(path.to_str().unwrap()).unwrap();
        let joined = Input::joined([file.part(0..4), b"free".to_vec().into(), Vec::new().into(), file.part(8..10), file]);
        let expected: &[u8] = b"0123free890123456789";
        for (joined, expected) in [(joined.part(3..15), &expected[3..15]), (joined, expected)] {
            assert_eq!((joined.length(), &joined.read_all().unwrap()[..]), (expected.len() as u64, expected));
            for at in 0..=expected.len() {
                for end in at..=expected.len() {
                    assert_eq!(joined.bytes(at as u64, end - at).unwrap(), expected[at..end]);
                }
                assert!(joined.read_at(at as u64, &mut vec![0; expected.len() - at + 1]).is_err());
            }
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_slice_is_read_like_a_file() {
        let source: &[u8] = b"0123456789";
        let bytes = |at| Source::bytes(source, at, 4).unwrap();
        assert_eq!([bytes(3), bytes(8), bytes(11)], [&b"3456"[..], b"89", b""]);
        assert!(source.read_at(8, &mut [0; 3]).is_err());
    }
}
