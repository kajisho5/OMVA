# ogg: read and write Opus, FLAC and Vorbis packets

## Implementation

Add Ogg version 0 framing with checksums, page sequence and continuation checks, header recognition, packet reconstruction and page-granule preservation. The example rewrites a logical stream under a new serial and compares all packet bytes and page positions with our reader.

## Verification

Two isolated Rust tests passed, including a CRC value derived by polynomial division, 255-byte terminators, continuation boundaries, damaged payloads and truncations. Generated 48 kHz PCM was encoded into three Ogg streams by ffmpeg n9.1. ffmpeg decoded each rewritten stream identically to its input. FLAC also matched the original PCM. Altering the polynomial failed damage. Removing continuation flags or zero-length terminations failed boundaries.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

One complete logical stream at a time. Chaining, multiplexing and repaging that requires inferring missing intermediate timestamps return errors. Packet payloads are opaque beyond mapping headers. No codec-level verification, seeking or real-time loss concealment. 32 MiB packet, one million packet and 512 MiB file limits. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.rfc-editor.org/rfc/rfc3533.txt
- https://www.rfc-editor.org/rfc/rfc7845.txt
- https://www.rfc-editor.org/rfc/rfc9639.txt
- https://xiph.org/vorbis/doc/Vorbis_I_spec.html

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py ogg passed (1/1) with the pinned ffmpeg toolchain.
