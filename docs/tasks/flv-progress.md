# flv: read and write FLV tags and composition times

## Implementation

Read and serialize Adobe FLV version 1 audio, video and script tags. Validate header track flags, stream IDs, previous sizes, AVC packet headers and AAC packet types. Expose presentation times with signed AVC composition offsets. Include PCM creation and tag remux examples.

## Verification

Two isolated tests and the fixture script passed. Verified extended timestamp order, negative composition offsets, previous sizes and every truncation of a single video tag. Changing timestamp order, shifting the composition offset incorrectly or reducing the previous size failed timestamps. Our reader reproduced each written tag. ffmpeg n9.1 decoded our PCM file byte-exactly. The generated AAC/AVC file round-tripped byte-for-byte and ffmpeg decoded identical audio and video before and after.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Unencrypted FLV v1 only. Script and codec payloads are preserved without AMF parsing, codec decoding or metadata rewriting. No enhanced FLV, external header extension preservation or live streaming. One million tags and 512 MiB serialized limit. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://veovera.org/docs/legacy/video-file-format-v10-1-spec.pdf

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py flv passed (1/1) with the pinned ffmpeg toolchain.
