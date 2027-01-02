# mxf: read and write OP1a and OP-Atom with clip-wrapped PCM

## Implementation

Create self-contained OP1a and OP-Atom files from 48 kHz signed little-endian PCM without a template. Build a primer, linked material and file packages, Wave descriptor, 25 fps timecode, clip-wrapped sound, constant-size sample index and random index pack. A caller-supplied unique UUIDv8 prefix provides deterministic identifiers. Check random index entries against actual partitions and guard metadata and index spans.

Read SMPTE KLV items, identify OP1a and OPAtom, check partition links and locate picture and sound essence. Serialize all keys, BER lengths and values, preserving existing widths. Replace equal-length essence without moving indexed data. The example can replace caller-identified PCM sound with silence.

## Verification

Four isolated tests and the generated script passed. Verified BER boundaries and operational labels. Changing BER shifts failed lengths, and omitting an Atom variant or misclassifying OP1a failed labels. Generated OP1a and OPAtom fixtures remuxed byte-for-byte. Our reader reopened each output. ffmpeg n9.1 found all-zero audio of unchanged length after replacement, with identical OP1a decoded video. Truncation and false lengths were rejected.

For both patterns and both 16 and 24 bits, generated mono, stereo and eight-channel clips (12 cases). Repeated writes, our reader, KLV reserialization and ffmpeg n9.1 decoding all matched the expected bytes. Checked partial samples, fractional timecode frames, invalid formats, bad index offsets, lengths and overflow. Changing the clip BER width, indexing channels instead of bytes per sample frame or writing a false RIP length each failed clip_layout.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Fresh files use one internal clip of 1–8 channels of signed 16- or 24-bit PCM, in multiples of 1920 sample frames. Supply a new 15-byte UUIDv8 prefix for each file. No input timestamps are available, so UTC fields carry the standard unknown value. Timecode starts at zero. For other essence, the writer preserves an existing layout. No new video package authoring, run-in, external essence, resizing existing essence or validation of all codec-specific metadata. Callers must keep edits consistent with the existing descriptor and index. No full MXF conformance claim. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://registry.smpte-ra.org/view/published/Labels.xml
- https://registry.smpte-ra.org/view/published/Groups.xml
- https://www.rfc-editor.org/rfc/rfc4539.txt
- https://www.rfc-editor.org/rfc/rfc6597.txt
- https://registry.smpte-ra.org/view/published/Elements.xml
- https://registry.smpte-ra.org/view/published/Essence.xml
- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-X.690-202102-I!!PDF-E&type=items
- https://registry.smpte-ra.org/view/published/Types.xml
- https://pub.smpte.org/doc/st377-1/20191128-pub/st377-1-2019.pdf
- https://pub.smpte.org/doc/st378/20040922-pub/st0378-2004_stable2010.pdf
- https://pub.smpte.org/doc/st390/20110331-pub/st0390-2011_stable2016.pdf
- https://pub.smpte.org/doc/st379-1/20090721-pub/st0379-1-2009_stable2015.pdf
- https://pub.smpte.org/doc/st382/20220608-pub/st382-2023.pdf
- https://pub.smpte.org/doc/st330/20220228-pub/st330-2022.pdf
- https://www.rfc-editor.org/rfc/rfc9562.txt

## Repository checks

On Linux, cargo test passed (703 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py mxf passed (1/1) with the pinned ffmpeg toolchain.
