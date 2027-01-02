# Subtitle interchange

From main e7df6cc. Separate read and write APIs, no program changes. 90 kHz integer times. Before returning a file the writer reads it back and verifies every cue, time, identifier, setting and text. Reject unrepresentable precision and characters. No conversion to replacement characters.

## Results

* Eleven text formats passed two-line Japanese round trips after one hour. Tested UTF-8 with and without BOM, and UTF-16LE/BE with BOM except for WebVTT which requires UTF-8. Tested Latin-1 accented SRT and refusal of Japanese in Latin-1. Encoding is an explicit caller choice. The UTF-16 checks for legacy syntaxes do not establish player compatibility.
* SRT, WebVTT, MPL2, PJS, JACOsub, SubViewer 2, RealText and MPSub passed overlapping cue round trips. WebVTT keeps cue identifiers, position, alignment and inline markup as text. No global STYLE, REGION or NOTE blocks. SRT retains supplied numeric IDs. JACOsub supports #T100 absolute counts with JL, MPSub supports FORMAT=TIME, RealText uses explicit times and a bare window. Only the tested headers and delimiters are covered.
* SubViewer 1, VPlayer and AQTitle use change events. Require an explicit closing event and reject overlapping output instead of changing the end time. AQTitle requires an explicit frame rate.
* EBU STL tests passed for 25 and 30 frames/s, overlapping text, line breaks and extensions across 112-byte fields. Limited to open subtitles in a single group with a restricted Latin graphic subset of CCT 00, little-endian serial numbers and plain text. The five character tables in Tech 3264 §4.2.2 do not include Japanese. No original production metadata or layout preservation, teletext, national extensions or full diacritics. External STL interoperability not verified.
* **MCC unsupported.** I did not obtain the MacCaption transport specification. No invented mapping between captions and transport packets.

Five isolated Rust test groups passed. Ran 2,048 pseudo-random buffers across 11 readers plus every truncation of both three-block STL files. Detected seven planted changes to clock rate, WebVTT settings, UTF-16 byte order, MPL2 scale, newline handling, STL line control and final block number. Cargo clippy passed. The example and tests/subtitles-rest/run_tests.py with pinned ffprobe 9.1 found the expected 3661 s start and 2 s duration in all eleven generated text files. VPlayer also exposed the empty closing event with a negative duration and RealText exposed the opening window at zero. This measures the intended cue timing only. No rendering claim.

## Sources

* https://www.w3.org/TR/webvtt1/
* https://www.loc.gov/preservation/digital/formats/fdd/fdd000569.shtml
* https://tech.ebu.ch/docs/tech/tech3264.pdf Tables 1–2 and Appendix 2
* https://wiki.multimedia.cx/index.php/MPL2
* http://unicorn.us.com/jacosub/jscripts.html
* https://fileinfo.com/extension/pjs and https://fileinfo.com/extension/aqt
* https://subtitleproc.sourceforge.net/help/formats.htm
* https://www.mplayerhq.hu/DOCS/HTML/en/subosd.html
* https://fate-suite.ffmpeg.org/sub/ public capability examples for the legacy text formats, including the MPSub time description. No implementation source or media in the patch.

Linux repository checks passed. cargo test ran 999 tests. python3 .claude/skills/verify/check.py subtitles-rest passed with the release example.

## WebVTT timestamp correction

The independent reader check against 506d421 accepted all seven malformed WebVTT timestamps, including a missing fraction and a single digit after the decimal point. The [WebVTT timestamp syntax](https://www.w3.org/TR/webvtt1/#webvtt-timestamp) requires two minute and second digits and three millisecond digits. Added separate field validation while preserving legacy clocks. NOTE followed by space or tab is also rejected as a non-cue block. Added a regression with the malformed starts, comment prefixes and the valid short minute form. cargo test --lib subtitles_rest:: passed six tests, cargo clippy --lib passed, the release library passed the independent harness and tests/subtitles-rest/run_tests.py passed on all eleven text formats.
