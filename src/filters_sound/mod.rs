//! Interleaved audio processing with bounded streaming state.
pub mod checks;
pub mod effects;
pub mod resample;
pub mod sound;
pub mod stretch;
mod catalog;
mod chain;
pub mod recipe;
pub use catalog::{Config,Arg,Kind,Spec,catalog,catalog_json};
pub use chain::{Chain,Format};
use catalog::Group;

use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

const MAX:usize = 1<<25;

/// Interleaved samples. One unit is full scale. Processing allows headroom.
#[derive(Clone,Debug,PartialEq)]
pub struct Audio {
    pub rate:u32,
    pub channels:usize,
    pub samples:Vec<f64>,
}

impl Audio {
    pub fn validate(&self) -> R<()> {
        if !(8000..=192000).contains(&self.rate) || !(1..=8).contains(&self.channels) {
            return Err(limit("expected 8 to 192 kHz and one to eight channels"));
        }
        if self.samples.len()>MAX { return Err(limit("audio block exceeds 32 Mi samples")); }
        if self.samples.is_empty() || !self.samples.len().is_multiple_of(self.channels) {
            return Err(bad("empty or incomplete audio frame"));
        }
        if self.samples.iter().any(|v| !v.is_finite()) { return Err(bad("non-finite audio sample")); }
        Ok(())
    }

    pub fn frames(&self) -> usize { self.samples.len()/self.channels }

    fn output(&self,samples:Vec<f64>,channels:usize) -> R<Audio> {
        let result = Audio { samples,channels,rate:self.rate };
        result.validate()?;
        Ok(result)
    }
}

#[cfg(test)]
mod storage {
    use super::*;
    #[test]
    fn boundaries() {
        let mut a = Audio { rate:8000,channels:1,samples:vec![0.0;8] };
        for rate in [7999,8000,192000,192001] {
            for channels in 0..=9 {
                a.rate = rate;
                a.channels = channels;
                a.samples = vec![0.0;channels];
                assert_eq!(a.validate().is_ok(),(8000..=192000).contains(&rate) && (1..=8).contains(&channels));
            }
        }
        a.rate = 48000;
        a.channels = 2;
        assert!(a.validate().is_err());
        a.samples = vec![f64::NAN,0.0];
        assert!(a.validate().is_err());
    }
}

#[cfg(test)]
mod integration;
