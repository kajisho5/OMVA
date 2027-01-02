# Independent review of #130

| Requirement | Result and gaps |
|---|---|
| 2:3 pulldown | Four pictures produce A A B B B C C D D D in field time. Top and bottom first tested. One row cannot supply both fields. |
| Inverse cadence | Reject one-row groups in either direction. Previously one equality could succeed on two empty fields. Check both repeats including the final plane. Does not infer cadence alignment. |
| Separation and weave | Exact opposite-parity rows including odd heights. A single chroma line remains shared in double-rate output. |
| Adaptive reconstruction | Checked replicated borders and upward midpoint rounding. Scan classification is heuristic. No camera validation or timestamp tests. |

Source: https://en.wikipedia.org/wiki/Three-two_pull_down and field arithmetic.
No normative detector thresholds or complete official corpus established.
The regression failed on the old module. Five focused tests passed under
rustc --test. Group validation now scans each input once and repeated
fields are compared as borrowed rows without four temporary field copies.

A Python generator (seed 127) varied size 1–33 by 1–31, layouts RGB,
444, 422, 420 and depth 8–16. Static double-rate or weave yielded
512 exact matches, 0 wrong, 0 refused. 2048 random wrong-length RGB
files all returned errors with no output, timeout or panic. This covers
length errors only. FFmpeg and ImageMagick read back a planar grey ramp.
Maximum 8192×4096 RGB8 weave took 12.58 s under load, peak child RSS
590916 KiB across the script.

Isolated tests caught 12/12 changes to minimum height, both repeat checks,
upper neighbour, tolerance, repeated source, comb count, static detection,
motion branch, row index, parity validation and second output parity.
Linux isolated optimized example with overflow checks and an error-type
stub. No full cargo test, clippy, pinned check.py or cross-platform result.
The existing Python verify function passed against the isolated example.
