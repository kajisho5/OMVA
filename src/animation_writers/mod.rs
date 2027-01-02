//! Displayed canvases in unassociated RGBA8. Each frame starts at a
//! tick on one clock. end is the instant just after the last display.
use crate::{R,PErr};

pub mod apng;
mod gif;
pub mod webp;

fn invalid(message:&str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",message)
}

fn unsupported(message:&str) -> PErr {
    crate::unsupported("unsupported_format",message)
}

#[derive(Clone,Copy,PartialEq,Eq)]
pub enum Format {
    Gif { dither:bool },
    Apng,
    Webp,
}

pub struct Frame {
    pub start:u64,
    pub rgba:Vec<u8>,
}

pub struct Animation {
    pub width:usize,
    pub height:usize,
    pub timescale:u32,
    pub end:u64,
    /// Total plays, including the first. Zero repeats indefinitely.
    pub plays:u32,
    pub frames:Vec<Frame>,
}

fn fraction(mut n:u64,mut d:u64) -> R<[u16;2]> {
    let (mut a,mut b)=(n,d);
    while b!=0 { (a,b)=(b,a%b); }
    n/=a;
    d/=a;
    if n>65535 || d>65535 { return Err(unsupported("APNG delay cannot be expressed as a 16-bit fraction")); }
    Ok([n as u16,d as u16])
}

fn ticks(n:u64,scale:u32,units:u32,limit:u32) -> R<u32> {
    let value=u128::from(n)*u128::from(units);
    let divisor=u128::from(scale);
    if value%divisor!=0 || value/divisor>u128::from(limit) {
        return Err(unsupported(&format!("delay {n}/{scale} cannot be expressed exactly at {units} ticks/s")));
    }
    Ok((value/divisor) as u32)
}

impl Animation {
    fn durations(&self) -> R<Vec<u64>> {
        let Some(first)=self.frames.first() else { return Err(invalid("no animation frames")); };
        if first.start!=0 || self.timescale==0 {
            return Err(invalid("animation needs a positive timescale and an initial timestamp of zero"));
        }
        let len=self.width.checked_mul(self.height).and_then(|n| n.checked_mul(4))
            .filter(|&n| n!=0 && n<=1<<28)
            .ok_or_else(||unsupported("invalid canvas or more than 64 Mi pixels"))?;
        let mut durations=Vec::new();
        for (i,f) in self.frames.iter().enumerate() {
            if f.rgba.len()!=len { return Err(invalid(&format!("wrong canvas size at frame {i}"))); }
            let next=self.frames.get(i+1).map_or(self.end,|s|s.start);
            durations.push(next.checked_sub(f.start).ok_or_else(||invalid(&format!("time goes backwards at frame {i}")))?);
        }
        Ok(durations)
    }

    /// Preserve encoded delays without rounding. Extremely short or
    /// zero delays can be clamped by a particular playback environment.
    pub fn encode(self,format:Format) -> R<Vec<u8>> {
        let durations=self.durations()?;
        let Self {width,height,timescale,plays,frames,..}=self;
        let timed=frames.into_iter().zip(durations);
        match format {
            Format::Gif {dither} => {
                // The Netscape extension counts repeats after the
                // initial display. Absence of that extension means once.
                let loops=match plays {
                    0=>Some(0),
                    1=>None,
                    n=>Some(u16::try_from(n-1).map_err(|_|unsupported("GIF repeat count exceeds 65535"))?),
                };
                let frames=timed.map(|(f,n)|Ok(crate::gif::Frame {
                    rgba:f.rgba,delay_cs:ticks(n,timescale,100,65535)? as u16,
                })).collect::<R<_>>()?;
                gif::encode(&crate::gif::Image {width,height,loops,frames},dither)
            }
            Format::Apng => {
                let frames=timed.map(|(f,n)|Ok(crate::png::Frame {
                    pixels:f.rgba,delay:fraction(n,u64::from(timescale))?,
                })).collect::<R<_>>()?;
                apng::encode(&crate::png::Image {width,height,depth:8,plays:Some(plays),poster:None,frames})
            }
            Format::Webp => {
                let loops=Some(u16::try_from(plays).map_err(|_|unsupported("WebP play count exceeds 65535"))?);
                let frames=timed.map(|(f,n)|Ok(crate::webp::Frame {
                    rgba:f.rgba,duration_ms:ticks(n,timescale,1000,0xffffff)?,
                })).collect::<R<_>>()?;
                webp::encode(&crate::webp::Image {width,height,background:[0;4],loops,frames})
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_are_exact() {
        assert_eq!(fraction(3003,90000).unwrap(),[1001,30000]);
        assert_eq!(fraction(0,1000000).unwrap(),[0,1]);
        assert!(fraction(1,90000).is_err());
        assert!(ticks(1001,30000,1000,0xffffff).is_err());
        assert_eq!(ticks(655350,1000,100,65535).unwrap(),65535);
        assert!(ticks(655360,1000,100,65535).is_err());
        assert!(ticks(u64::MAX,1,1000,0xffffff).is_err());
    }

    #[test]
    fn absolute_times_define_each_display() {
        let mut a=Animation {
            width:1,height:1,timescale:1000,end:180,plays:3,
            frames:[0,50,130].map(|start|Frame {start,rgba:vec![0,255,0,255]}).into(),
        };
        assert_eq!(a.durations().unwrap(),[50,80,50]);
        a.end=100;
        assert!(a.durations().is_err());
        a.end=180;
        a.frames[0].start=10;
        assert!(a.durations().is_err());
        a.width=usize::MAX;
        a.frames[0].start=0;
        assert!(a.durations().is_err());
    }
}
