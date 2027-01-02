# JPEG on main e7df6cc

The header reader used for standalone images accepted a frame declaring four components with only three records. Both probe and analyze returned success with verified=true. T.81 B.2.2 and Table B.2 require Lf = 8 + 3 Nf and unique identifiers. Check the component count, identifiers, horizontal and vertical sampling factors and quantizer index before deriving colour information. Only the JPEG header reader changes.

- A generated regression failed on the old reader. The new reader rejects contradictory lengths and invalid fields. Both programs rejected the four-component example after this change and still read the unmodified FFmpeg 9.1 image.
- cargo test --lib jpeg:: passed 23/23, cargo clippy --lib passed and python3 .claude/skills/verify/check.py jpeg passed. Repository comparison across 41 elementary streams had a maximum one-level difference.
- Seed 901. 512 random 1–70 by 1–65 inputs across grayscale, 420, 422 and 444, baseline and progressive, including partial MCUs. Compared OMVA and FFmpeg planar output sample by sample after OMVA encoding. 8 exact and 504 with peak error 1. The example refused 2048 truncations and damaged signatures without output, crash or timeout.
- Detected 7/7 seeded errors in the record count comparison, duplicate ID check, both sampling factors, quantizer selector, JFIF recognition and scan end.

No new coding process, entropy validation by the header-only API, exhaustive progressive scan coverage, full workspace or cross-platform run.
