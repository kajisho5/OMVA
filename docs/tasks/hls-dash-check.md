# Independent review of #191

| Reference | Findings and limits |
|---|---|
| RFC 8216 §§4.2, 4.3.3.1 | Reject signed and overlong targets. Accept the full 1–20 digit unsigned 64-bit domain. Check the nearest-second boundary. Still single-map millisecond VOD. |
| W3C MSE ISO BMFF §4 | Reject inconsistent full-box versions, flags, track ID and lengths including missing optional tfhd fields and truncated 64-bit tfdt. One nonempty traf with relative data offset. No initialization authoring, encryption or composition offsets. |
| DASH-IF IOP 4.3 | Reviewed duration template and numbering. Original canonical MPD example only. No schema or general player validation. |

Seed 191, 512 Python playlists varying duration, target and 1–50 samples. Rebuilt a local fMP4 from FFmpeg headers and a 16×16 intra sample. Python m3u8 parsed 512/512 rewritten playlists with expected durations and URIs. Pinned FFmpeg decoded all 512 with exact frame counts and pixels, 0 wrong or refused. Used passthrough timestamps after default frame-rate conversion duplicated short sequences. A two-frame case had two packets at 0 and 40 ticks.

All 2,048 signed/overlong target, parent-path and broken terminator inputs refused without panic, false success or 10 s timeout. 17.26 s including tools, peak child RSS 34,560 KiB. Assemble into a single pre-sized buffer without nested temporary box copies. Both isolated regressions failed before and passed after. Original example passed. Detected 12/12 mutations after adding a full-length invalid tfdt version test.

No official corpus verified. No live fetching, full CMAF certification, full workspace or other OS tests.
