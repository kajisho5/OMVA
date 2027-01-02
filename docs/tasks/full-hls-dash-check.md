# Independent check of #240

RFC 8216 §§4.3.1.2 and 4.3.2–4.3.4. Reject duplicate protocol versions and mixed HLS master and media tags, even when a tag does not contribute a returned object. Previously a map, discontinuity, key reset or date could silently disappear in a master, and a non-audio rendition or session tag could be lost in a media playlist. Classify all four RFC tag groups before handling individual attributes. Unknown extensions remain outside this classification.

The generated regression failed against the previous parser. Passed 9/9 focused cargo test --lib hls_dash:: tests, cargo clippy --lib and python3 .claude/skills/verify/check.py full-hls-dash with pinned FFmpeg. The latter covers locally generated HLS and DASH, packet timing and payload equality, local readback and live windows.

Seed 240, compared the release example's --read output with the exact number, nanosecond duration and URI of every segment in 512 generated playlists. All matched. Rejected 2048 duplicate-version and mixed-tag inputs with no output, panic or timeout. The manifest tests also tried 4096 changes each to HLS and DASH without panic. Detected 7/7 injected errors in duplicate detection, master/media classification, map and session tag recognition, mutual exclusion and sequence origin.

No remote playback or downloads through manifest references, exhaustive XML or playlist conformance, full workspace Cargo run, or changes to shared movie handling.
