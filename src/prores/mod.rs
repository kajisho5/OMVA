//! Apple ProRes, SMPTE RDD 36:2015. The input unit is one complete icpf frame.
use crate::{corrupt, unsupported, PErr, R};
mod layout;
mod scan;
mod vlc;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("ProRes: {message}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: usize,
    pub height: usize,
    /// 2 for 4:2:2, 3 for 4:4:4.
    pub chroma: u8,
    /// 0 for progressive, 1 for top field first, 2 for bottom field first.
    pub interlace: u8,
    /// 0, 8 or 16 bits.
    pub alpha: u8,
}

impl Format {
    fn check(&self) -> R<()> {
        if self.width == 0 || self.height == 0 || (self.interlace != 0 && self.height < 2) {
            return Err(invalid("empty frame or field"));
        }
        if self.width > 8192 || self.height > 4320 {
            return Err(unsupported("dimensions_exceeded",
                &format!("ProRes {}x{} exceeds 8192x4320", self.width,self.height)));
        }
        if !matches!(self.chroma,2|3) || self.interlace > 2 || !matches!(self.alpha,0|8|16) {
            return Err(invalid(&format!("reserved frame format {self:?}")));
        }
        Ok(())
    }
}

/// Read the format and check the sizes of both fields and every slice before allocation.
pub fn inspect(frame: &[u8]) -> R<Format> {
    Ok(layout::parse(frame)?.format)
}
