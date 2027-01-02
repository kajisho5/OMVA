//! Write a generated two-line timing probe for an independent demuxer.
use omva::subtitles_rest::{Cue,Format::*,Encoding,write};
use std::io::Write;

fn main() -> Result<(),String> {
    let format = match std::env::args().nth(1).as_deref() {
        Some("srt")=>Srt,Some("webvtt")=>WebVtt,Some("pjs")=>Pjs,Some("mpl2")=>Mpl2,
        Some("vplayer")=>VPlayer,Some("subviewer1")=>SubViewer1,Some("subviewer")=>SubViewer2,
        Some("aqtitle")=>AqTitle(25),Some("mpsub")=>MpSub,Some("realtext")=>RealText,
        Some("jacosub")=>JacoSub,_=>return Err("expected subtitle demuxer name".into()),
    };
    let mut cue = Cue::new(3661*90000,3663*90000,"AB\nCD");
    if format==Srt { cue.id="1".into(); }
    let bytes = write(&[cue],format,Encoding::Utf8).map_err(|e| e.message)?;
    std::io::stdout().write_all(&bytes).map_err(|e| e.to_string())
}
