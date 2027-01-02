# Independent review of #131

| Requirement | Verification and gaps |
|---|---|
| Linear blend | Opaque source-over equation in W3C Compositing and Blending §9. Interpolate stored samples directly, eliminating redundant chroma work and divisions. At half time 1 and 32 rounded to 16 instead of 17 before repair. |
| Motion compensation | Checked displacement signs, SAD, clamped bilinear samples and centered windows. Preserve code units until final rounding. No occlusion model or official motion vector suite. |
| Playback | Checked rational indexing, reverse, hold and repeat boundaries. No timestamp model. Non-dyadic fractions still use floating point. |

Sources: https://www.w3.org/TR/compositing-1/ and block matching
and bilinear interpolation as described in #131.
The rounding regression failed before repair. Five focused tests passed.
Isolated rustc --test runs caught 13/13 faults after adding a test for
the missed block anchor. The other changes affected both sampling signs,
reverse indexing, period modulo, fractional time, blend sign, radius
limit, output limit, repeat count, displacement sign, rounding and speed.

Python seed 127 generated 512 independent frame pairs, 1–33 by 1–31,
RGB/444/422/420, 8–16 bits. Compared every midpoint sample with integer
(x+y+1) div 2. 512 correct, 0 incorrect, 0 rejected. 2048 wrong-length
1×1 RGB inputs all failed without output, panic or timeout. This does
not cover arbitrary valid-length changes. FFmpeg and ImageMagick read
a planar grey ramp byte-for-byte. Maximum 8192×4096 RGB8 blend took
13.28 s under load, peak child RSS 689256 KiB over the script.
Linux isolated optimized example with overflow checks and an error-type
stub. No full cargo test, clippy, pinned check.py or cross-platform result.
The existing Python verify function passed against the isolated example.
