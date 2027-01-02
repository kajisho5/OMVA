# JPEG 2000 follow-up to #241

Based on main e7df6cc. Ported the codec-specific changes from #241 alongside main's look, plane_sizes, palette, opacity and tile-part count handling. Kept native signed samples, component_sizes, multiple precincts, reversible ROI and HT cleanup and refinement. No change to shared code. This branch supersedes the sample-exact rejection policy in #241.

### Reconstruction

- ITU-T T.800 E-6 and Annex F. Retain the midpoint at the last coded plane, reconstruct the 9/7 coefficients and keep the inverse transform outputs in floating point through the first three components.
- G.3.2 equations G-12 through G-14. Use the inverse ICT on unrounded components with equal separation and precision. Only then round, level shift and clip. Keep the separate integer RCT. Reject inconsistent component transforms.
- H.1. When realigning ROI magnitudes, account for the extra fractional bit. Preserve the midpoint when padding is removed. Retain component-specific transforms and tile quantization in their supported layouts.

### ISO/IEC 15444-4 Ed.4

Used the [electronic insert](https://standards.iso.org/iso-iec/15444/-4/ed-4/en/electronic_insert.zip). Of 101 inputs, **40 were exact, 8 more within tolerance, 0 outside tolerance and 53 refused**. Rechecked the same reference coverage as #241, including reduced resolution for p0_08 and the referenced four components for p0_13. Raw comparisons use class 1 references. JP2 uses FFmpeg planes for files 1–8 and the supplied TIFF for file 9. JPH uses corresponding JP2 planes per T.803 G.5.2. No claim of complete profile conformance.

The new test checks **every component** against both limits in T.803 (02/2024) Tables C.6–C.8, with no relaxed HT allowance. Reversible fourth components remain exact. The two columns below are independent maxima over components.

| Stream | Peak | Largest MSE |
| --- | ---: | ---: |
| p0_04 | 2 | 0.38740 |
| p0_05 | 1 | 0.23757 |
| p0_06 | 367 | 2514.67746 |
| p1_02 | 2 | 0.38896 |
| p1_03 | 1 | 0.22524 |
| p1_04 | 253 | 56.38840 |
| hifi_p1_02 | 28 | 36.87360 |
| ds1_ht_04_b9 | 253 | 56.38840 |

First refusal by diagnostic: incomplete HT propagation 11, incomplete HT precision 10, nonzero grid origin 7, spatial progression with multiple precincts 7, extended coding capabilities 4, HT magnitude range 4, other HT coding sets 3, JPX without JP2 compatibility 3, offset or empty tile component 2, application-defined JPH colour 2. This includes p1_06 with 3 by 3 tiles at shifted origins. No guessed JPX handling. T.801 text was unavailable for #241.

### Verification

- Build with cargo build --release --example jpeg2000_decode, then run python3 tests/jpeg2000/tolerance.py electronic_insert.zip. The generated irreversible-packet test failed with the #241 guards in place. cargo test --lib jpeg2000:: passed 34/34, cargo clippy --lib and python3 .claude/skills/verify/check.py jpeg2000 passed.
- Seed 803. 512 Pillow/OpenJPEG RGB images using irreversible wavelets and ICT, all five progression orders and five compression settings. 6 exact and 506 with maximum difference one against the external reconstruction. Another 512 FFmpeg 9.1 libopenjpeg 9/7 images without ICT all differed by at most one level from ImageMagick. These are additional comparisons without official thresholds.
- Rejected 2048 truncations and damaged SIZ lengths from the eight streams without output or crashes. Eight isolated mutations detected in all four ICT coefficients, transform selection, ROI threshold, sign and midpoint.

No exhaustive combinations of tile offsets, packet headers and HT precision, maximum dimensions, cross-platform checks or full workspace test.
