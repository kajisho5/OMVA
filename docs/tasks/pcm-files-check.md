# Independent review of #135

| Specification | Findings |
|---|---|
| AIFF-C 1991 §§2–5 | FVER and frame counts checked. Enforce zero chunk padding. Permit absent SSND with zero declared frames. No fractional rates or blocked data. |
| Apple CAF, Audio Description and Data | Refuse a second description instead of silently accepting conflicting rates. No packet tables. |
| AU | Checked offset, length, channel count and big-endian integer samples. No companding. |
| EBU Tech 3306 §§3.4–3.5 | RF64 writer now uses the fact sentinel and ds64 count. Reader checks explicit fact lengths against payload. Keep upstream extended tables and honor non-sentinel 32-bit fields before ds64. |
| ITU-R BS.2088-2 WAVE annex §§1–3 | Require fmt before data, check cbSize and require fact for IEEE float. The PR's float BW64 extension remains outside the PCM profile described in §1.2. |
| Wave64 | Whitepaper unavailable. Still unsupported. |

Sources are the editions linked in #135. No exhaustive official vector
suite established. Linux only. No >4 GiB file or full cargo test/clippy.
New tests failed before repair. Five module tests passed under rustc.
The Python verify function passed 32 combinations with pinned FFmpeg.
Independent Python aifc/sunau generation (seed 135, 1–129 frames, 1–8
channels for AIFF or 1/2/4 for AU, 8–32 bits, 8–192 kHz) produced
470 exact reads, 0 wrong, 42 correct rejections. Those odd AIFF files
included the external pad in SSND size contrary to the pad rule.
Correcting that size alone yielded 512/512 matches. Python readers
recovered all 512 corresponding OMVA outputs. 2048 truncated, bad
signature or bad length files all failed without output, panic or timeout.
The 32 MiB RF64 round trip and cmp took 0.56 s, peak child RSS
66576 KiB. Write borrowed payload directly when extracting.

Before the upstream update, tests detected 12/12 injected changes to pad validation, empty SSND,
CAF duplicate detection, cbSize, order, fact count and presence, ds64
length, bias, endian reversal, rate exponent and version size.

Rebased on 386c449 after #135 added significant bits, extensible WAVE and extended size tables. Kept the new parsing and tested explicit lengths and fact counts with unused ds64 fields set to all ones. All eight PCM tests and three math tests passed. Reran the updated Python verify function with pinned FFmpeg, the 512 external inputs and 2048 damaged files with unchanged outcomes. The repeat 32 MiB run took 0.63 s, 66588 KiB peak child RSS. Detected all 12 new mutations to AIFF padding and version, SSND, CAF description, fact handling, RIFF and data sizes, chunk order and endian conversion.
