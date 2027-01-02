# mpeg-ps: parse and packetize MPEG-2 program streams

## Implementation

Read MPEG-2 pack headers, clocks, audio, video and private PES payloads, PTS and DTS. Write sectorized .mpg or .vob program data with a system header, SCR, 2048-byte packs, padding, split elementary streams and an end code. Private payloads include the substream header supplied by the caller.

## Verification

Two isolated Rust tests and generated checks passed. Verified SCR from sector byte positions, marker and 33-bit timestamp boundaries, payload recovery and truncation errors. ffmpeg n9.1 decoded both written files to the same raw frames as the elementary video. Our reader also extracted a reference VOB payload byte-for-byte. A wrong time multiplier failed sectors. Shifting timestamp prefixes or skipping the first SCR marker failed marker_bits.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

MPEG-2 syntax only. MPEG-1 packs, encryption, stream maps, directories, DVD menus and navigation authoring are unsupported. Private payloads remain opaque. This is packetization with supplied timestamps, without decoder buffer scheduling or DVD-Video conformance certification. System and optional PES metadata are not round-tripped. 512 MiB output limit. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.222.0-202106-S!!PDF-E&type=items
- https://dvd.sourceforge.net/dvdinfo/mpeghdrs.html
- https://dvd.sourceforge.net/dvdinfo/packhdr.html
- https://dvd.sourceforge.net/dvdinfo/pes-hdr.html

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py mpeg-ps passed (1/1) with the pinned ffmpeg toolchain.
