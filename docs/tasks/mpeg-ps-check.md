# Independent review of #138

| H.222.0 (06/2021) | Result and gaps |
|---|---|
| Table 2-21 | Bound ESCR, ES rate, trick mode, copy information, CRC and extension fields by the declared PES header. Check marker bits and 32-byte stuffing limit. CRC value, trick mode semantics and extension-2 contents are not verified. |
| Tables 2-39 and 2-40 | Checked SCR and stuffing. Validate system markers and stream bound prefixes. Extended system IDs remain unsupported. |
| Padding stream | Reject non-FF padding. Private stream payloads remain opaque. |
| Scheduling | Verified sector clock arithmetic. No P-STD simulation or DVD navigation validation. |

Source: ITU-T H.222.0 June 2021 linked by #138. No exhaustive official
vector suite established. Two new tests failed before repair. All four
focused tests and the existing Python verify function passed. The latter
compares both .mpg and .vob decodes with the elementary video.
Tests detected all 13 injected faults: six optional flags, stuffing
length and byte, three system markers, padding byte and clock multiplier.

Seed 138, pinned FFmpeg, 512 MPEG-2 VOBs from random gray8/16 and RGB24,
even sizes 16–94, 1–5 frames, varying frame rate, quality and GOP.
Extracted video matched 512 elementary streams exactly, 0 wrong, 0
rejected. Four invalid marker/flag combinations per generated OMVA
file gave 2048 errors, no output, panic or timeout. Offsets accounted
for variable pack stuffing. MediaInfo read dimensions and FFmpeg
recovered the example payload. Entire script 27.69 s, peak child
RSS 31456 KiB. No clear excess allocation on these sizes.
Linux isolated optimized example with error stub and overflow checks.
No maximum-file, full cargo test, clippy, check.py or cross-platform run.
