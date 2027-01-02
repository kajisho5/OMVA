# Independent review of #136

| Requirement | Evidence and gaps |
|---|---|
| Microsoft AVIMAINHEADER.dwStreams | Compare declared count to the actual strl list count. Never allocate from that field. |
| RIFF hdrl and avih | Track presence separately from width. A second header could previously conceal zero dimensions. |
| AVI 1.0 idx1 and OpenDML | Checked index type, relative offsets and payload positioning. Recovery ignores broken indexes. Empty AVIX by itself is not treated as corruption because OpenDML permits it. |
| AVI streams | Checked time base and fixed sample alignment. No codec-level validation, editing order or field indexes. |

Sources: Microsoft's AVI RIFF File Reference, AVIMAINHEADER and
OpenDML AVI File Format Extensions linked by #136. No complete official
suite established. Both regressions failed before repair. Four isolated
module tests passed. Tests caught all 12 changes to header presence,
count comparison, standard offset and type, packet offset and length,
index base, superindex target, legacy offset, written stream count,
RIFF length and movie counter.

Seed 136, pinned FFmpeg n9.1, 512 PNG-in-AVI files, 1–5 frames,
1–90 fps and random dimensions including odd sizes. Inputs were BGR24,
gray8/16, YUV420 and YUYV422. Python independently checked dimensions,
packet count, sizes and payload prefixes. 512 matches, 0 wrong, 0 refused.
Not a full pixel comparison. Four bad fields per file (stream count,
width, height and RIFF size) yielded 2048 errors, no panic or timeout.
Earlier generator attempts with raw BGR and small FFV1 slices failed
at the external encoder and are excluded.

MediaInfo read both versions and FFmpeg decoded exact video and audio
in the Python verify function. A sparse 2155292916-byte example yielded
1370 packets and three segments in 0.81 s for write and scan. Peak child
RSS across the script was 30368 KiB. No obvious buffer waste found.
Linux isolated optimized Rust example with error stub and overflow checks.
No full cargo test, clippy, pinned check.py or cross-platform result.
