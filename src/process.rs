//! What surrounds the work of a component: its arguments, its report, and the
//! defects that it finds in itself. The rules are those of the error taxonomy
//! registry, §2.

use crate::{PErr, R};
use std::ffi::OsString;
use std::io::Write;
use std::panic::{catch_unwind, set_hook, take_hook, AssertUnwindSafe};
use std::sync::Mutex;

/// The arguments of the process, without the name of the program.
pub fn arguments() -> R<Vec<String>> {
    texts(std::env::args_os().skip(1))
}

fn texts(arguments: impl Iterator<Item = OsString>) -> R<Vec<String>> {
    let text = |(index, argument): (usize, OsString)| {
        argument.into_string().map_err(|argument| {
            let message = format!("argument {} is not Unicode text: {}", index + 1, argument.to_string_lossy());
            PErr::new("invalid_argument", "not_unicode", message)
        })
    };
    arguments.enumerate().map(text).collect()
}

/// Write a report to standard output.
pub fn print(report: &str) -> R<()> {
    let mut output = std::io::stdout().lock();
    output
        .write_all(report.as_bytes())
        .and_then(|()| output.flush())
        .map_err(|e| PErr::new("io_error", "write_failed", format!("failed to write the report: {e}")))
}

/// What the first panic was about.
static DEFECT: Mutex<String> = Mutex::new(String::new());

/// Do the work of a component. A panic is a defect: a rule on which the code
/// relies does not hold. It becomes an error like any other, and what the work
/// holds is released, so that a temporary file is deleted.
pub fn caught<T>(work: impl FnOnce() -> R<T>) -> R<T> {
    let usual = take_hook();
    set_hook(Box::new(|panic| {
        let place = panic.location().map(|at| format!("{}:{}", at.file().replace('\\', "/"), at.line()));
        let mut defect = DEFECT.lock().unwrap_or_else(|e| e.into_inner());
        // If a thread panics, the one that waits for it panics as well.
        if defect.is_empty() {
            *defect = format!("{}: {}", place.unwrap_or_default(), panic.payload_as_str().unwrap_or_default());
        }
    }));
    let result = catch_unwind(AssertUnwindSafe(work));
    set_hook(usual);
    result.unwrap_or_else(|_| {
        let defect = std::mem::take(&mut *DEFECT.lock().unwrap_or_else(|e| e.into_inner()));
        Err(PErr::new("verification_failed", "internal_error", format!("defect of this program at {defect}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_defect_is_an_error_like_any_other() {
        struct Held<'a>(&'a mut bool);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                *self.0 = true;
            }
        }
        let mut released = false;
        let entries = [1u8, 2, 3];
        let result = caught(|| {
            let _held = Held(&mut released);
            Ok(entries[entries.iter().map(|&n| n as usize).sum::<usize>()])
        });
        let error = result.unwrap_err();
        assert_eq!((error.category.as_str(), error.code.as_str()), ("verification_failed", "internal_error"));
        assert!(error.message.contains("src/process.rs:"), "{}", error.message);
        assert!(error.message.ends_with("the len is 3 but the index is 6"), "{}", error.message);
        assert!(released);

        // The place in a thread of its own counts, not the one that waits.
        let threads = || std::thread::scope(|scope| scope.spawn(|| panic!("in the thread")).join());
        let result = caught(|| threads().map_err(|_| panic!("in the one that waits")));
        assert!(result.map(|()| 0).unwrap_err().message.ends_with("in the thread"));
        assert_eq!(caught(|| Ok(1)).unwrap(), 1);
    }
}
