# avi: write AVI and OpenDML and recover packets from movie lists

## Implementation

Write RIFF AVI 1.0 or segmented OpenDML to an empty seekable output. Emit idx1 and, for OpenDML, per-stream superindexes and standard indexes, AVIX extensions and dmlh. Scan bounded movie and record lists in physical order to return packet offsets even with missing or corrupted index entries.

## Verification

Two isolated tests and the generated script passed. BGR24 and PCM in both versions decoded byte-for-byte with ffmpeg n9.1. Verified damaged index entries and removed idx1. index_targets failed for three separate faults in the standard-index data offset, type byte and reader payload offset. Also ran the large example on a sparse file of 2,155,292,916 bytes. Our reader counted 1,370 packets across three segments. ffprobe -count_packets found 685 video and 685 audio packets. ffmpeg -xerror -map 0 -c copy -f null consumed the whole file successfully.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Video-first writer with caller-supplied codec format bytes and physical playback order. No index-dependent editing order, palette changes, field indexes or reconstruction of damaged parent chunk boundaries. Reader returns locations, not codec validation or keyframe inference. Limits include two million packets, 512 MiB per written packet, 768 MiB packet budgets per segment, and 100 streams. The large-file check used sparse zero video frames. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://learn.microsoft.com/en-us/windows/win32/directshow/avi-riff-file-reference
- https://www.jmcgowan.com/odmlff2.pdf
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avimainheader
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avistreamheader
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avioldindex
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader
- https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Media/DirectShow/constant.AVIF_HASINDEX.html
- https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Media/DirectShow/constant.AVIIF_KEYFRAME.html
- https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Media/DirectShow/constant.AVIF_MUSTUSEINDEX.html
- https://www.alexander-noe.com/video/documentation/avi.pdf

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py avi passed (1/1) with the pinned ffmpeg toolchain.
