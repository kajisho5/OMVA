# mxf: read and rewrite OP1a and OPAtom layouts

## Implementation

Read SMPTE KLV items, identify OP1a and OPAtom, check partition links and locate picture and sound essence. Serialize all keys, BER lengths and values, preserving existing widths. Replace equal-length essence without moving indexed data. The example can replace caller-identified PCM sound with silence.

## Verification

Two isolated tests and the generated script passed. Verified BER boundaries and operational labels. Changing BER shifts failed lengths, and omitting an Atom variant or misclassifying OP1a failed labels. Generated OP1a and OPAtom fixtures remuxed byte-for-byte. Our reader reopened each output. ffmpeg n9.1 found all-zero audio of unchanged length after replacement, with identical OP1a decoded video. Truncation and false lengths were rejected.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

The SMPTE ST 377-1, 378 and 390 full text endpoints returned 403. Used the published SMPTE registers for labels, syntax, field order and widths and ITU BER rules. This is a layout-preserving writer. Creating new package metadata and indexes from scratch, run-in, external essence, changes to encoded sizes and validating codec-specific metadata are unsupported. Callers must keep edits consistent with the existing descriptor and index. No full MXF conformance claim. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://registry.smpte-ra.org/view/published/Labels.xml
- https://registry.smpte-ra.org/view/published/Groups.xml
- https://www.rfc-editor.org/rfc/rfc4539.txt
- https://www.rfc-editor.org/rfc/rfc6597.txt
- https://registry.smpte-ra.org/view/published/Elements.xml
- https://registry.smpte-ra.org/view/published/Essence.xml
- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-X.690-202102-I!!PDF-E&type=items
- https://registry.smpte-ra.org/view/published/Types.xml
- https://pub.smpte.org/doc/st377-1/2019/st377-1-2019.pdf
- https://pub.smpte.org/doc/st378/2004/st378-2004.pdf
- https://pub.smpte.org/doc/st390/2011/st390-2011.pdf

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py mxf passed (1/1) with the pinned ffmpeg toolchain.
