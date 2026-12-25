//! The chapter marks of the box `chpl` (analyze-spec.md §6.1).

/// The version that the known files have. Others are not read.
const VERSION: u8 = 1;
/// Version, flags, and a field without a meaning. Then the number of marks.
const HEAD: usize = 8;

/// How many units of the times are a second.
pub const TIMESCALE: u32 = 10_000_000;

/// Where a chapter begins. It lasts until the next one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mark<'a> {
    /// In units of [`TIMESCALE`].
    pub start: u64,
    /// UTF-8, if the file is right.
    pub title: &'a [u8],
}

#[derive(PartialEq, Debug)]
pub enum Unreadable {
    /// The box has another version.
    Version,
    /// The box is shorter than what it states.
    Truncated,
}

/// The marks in the content `d` of a box, in the order in which they are there.
pub fn read(d: &[u8]) -> Result<Vec<Mark<'_>>, Unreadable> {
    if d.first() != Some(&VERSION) {
        return Err(Unreadable::Version);
    }
    let (&count, mut rest) = d.get(HEAD..).and_then(|d| d.split_first()).ok_or(Unreadable::Truncated)?;
    let mut marks = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let (start, behind) = rest.split_first_chunk().ok_or(Unreadable::Truncated)?;
        let (&length, behind) = behind.split_first().ok_or(Unreadable::Truncated)?;
        let title = behind.get(..length as usize).ok_or(Unreadable::Truncated)?;
        marks.push(Mark { start: u64::from_be_bytes(*start), title });
        rest = &behind[title.len()..];
    }
    Ok(marks)
}

/// The content of a box with these marks. `None` if it cannot hold them.
pub fn written(marks: &[Mark]) -> Option<Vec<u8>> {
    let mut d = vec![VERSION, 0, 0, 0, 0, 0, 0, 0, u8::try_from(marks.len()).ok()?];
    for mark in marks {
        d.extend(mark.start.to_be_bytes());
        d.push(u8::try_from(mark.title.len()).ok()?);
        d.extend(mark.title);
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_again() {
        let marks = [Mark { start: 0, title: "序章".as_bytes() }, Mark { start: u64::MAX, title: b"" }];
        let d = written(&marks).unwrap();
        assert_eq!((d.len(), read(&d).unwrap()), (9 + 9 + 6 + 9, marks.to_vec()));
        for length in 1..d.len() {
            assert_eq!(read(&d[..length]), Err(Unreadable::Truncated), "{length} bytes");
        }
        assert_eq!((read(&[]), read(&[0; 40])), (Err(Unreadable::Version), Err(Unreadable::Version)));
        assert!(written(&vec![marks[1]; 255]).is_some() && written(&vec![marks[1]; 256]).is_none());
        assert!(written(&[Mark { start: 0, title: &[b'a'; 256] }]).is_none());
    }
}
