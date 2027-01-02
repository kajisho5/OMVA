# subtitles-picture: read, render and write DVB and DVD bitmap subtitles

## Implementation

Add DVB display-set and DVD subpicture readers and indexed bitmap writers. Decode 2/4/8-bit DVB pixel strings, explicit palettes, field order, DVD command sequences and nibble runs into positioned straight RGBA images. DVD display colours come from a separate program-chain palette.

## Verification

Two isolated tests and both generated round trips passed. Checked explicit short pixel codes, odd-height fields, exact DVD nibble bytes, known transparent and white pixels, all truncation prefixes and invalid lengths. Shifting the DVB run count failed runs. Reversing transparency or field order failed fields.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Blu-ray Part 3 section 9.14 could not be accessed. The public Matroska mapping refers to that document without defining composition and object decoding. PGS returns an explicit unsupported error. DVB is limited to a complete page, one full-region interlaced object, matching coding depth and explicit CLUT. No inherited state or display definition extensions. DVD handles a static display with caller-supplied palette, without changing colours over time. Verified raw segments, not PES/VOB integration. No ffmpeg comparison. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.etsi.org/deliver/etsi_en/300700_300799/300743/01.06.01_60/en_300743v010601p.pdf
- https://www.matroska.org/technical/subtitles.html
- https://dvd.sourceforge.net/dvdinfo/spu.html
- https://sam.zoy.org/doc/dvd/subtitles/
- https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.601-7-201103-I!!PDF-E.pdf

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py subtitles-picture passed (1/1) with the pinned ffmpeg toolchain.
