# Independent review of #127 at 3532469

| Requirement | Evidence and gaps |
|---|---|
| Adobe Cube 1.0 §§5.3–5.4 | Enforce 250 bytes before trimming even on comments and ±1e37 on numbers. Filename extension is outside the string parser. |
| §§5–7 | Checked title, duplicate directives, domains, row counts, N bounds and red-fastest indexing. No exhaustive character-set test. |
| §§6–8 | Direct vertex weights preserve endpoints beside 1e30. The old linear formula returned cyan for white. Regressions cover both LUT types. Extreme cancellation between nonzero weights remains possible. |
| ITU-R BT.601-7, 709-6, 2020-2 | Checked luma coefficients and limited 16/219/224 scaling. No constant-luminance or gamut conversion. |
| BT.2100-3 and BT.2446-1 §4.1 Tables 1–3 | Compared PQ constants, HLG gain, curve and chroma correction with the equations. No physical display or calibrated HDR vector suite. |

Linux release example, overflow checks enabled, LTO off, 16 codegen units.
A separate Python generator (seed 127) varied width 1–33, height 1–31,
depth 8–16, RGB or neutral-chroma 444/422/420 and brightness in integer
steps. Exact integer oracle: 512 correct, 0 wrong, 0 rejected.
For a 1×1 RGB frame, 2048 random files of invalid lengths (0–2047,
substituting 2049 for 3) produced 2048 errors, no success, panic or timeout.
This tests framing, not detection of arbitrary valid-length pixel changes.
Adobe Annex A.2–A.4 all loaded after restoring PDF column spaces.
For input (0,128,255) the outputs were (0,158,255), (0,128,255)
and (0,160,255). No separate official suite established.
FFmpeg and ImageMagick read back a planar grey ramp byte-for-byte.
A maximum 8192×4096 RGB8 contrast run took 12.54 s under build load.
Peak child RSS across the script was 492600 KiB. Reserve the exact
validated byte count to avoid repeated buffer growth.

The two new tests failed before repair in cargo test --lib filter_color.
Isolated rustc --test runs detected 12/12 changes after adding the missed
brightness sign assertion. Other changes were the three red coefficients,
PQ exponent, luma scale, gamma reciprocal, hue divisor, number limit,
line limit, tetrahedron weight sign and stride order.
No cross-platform check. Sources are the editions linked by #127.
