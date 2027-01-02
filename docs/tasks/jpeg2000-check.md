# Independent check of #118

| ITU-T T.800 (06/2019) | Finding |
| --- | --- |
| I.5.3.1 and I.5.3.2, A.5.1 | Check dimensions and unsigned component precision against SIZ before reconstructing tiles and when querying sizes. Reject signed and varying precision declarations outside the supported subset. |
| I.5.3.3 and I.5.3.6 | Direct sRGB and sYCC could succeed with fewer than three channels. Reject this case separately from palette mapping. |
| Annexes E and F | Irreversible reconstruction differences below remain unclassified. |
| Annexes A and H | Nonzero origins, multiple precincts, ROI and more than four components remain outside coverage. |

The old decoder accepted contradictory colour and signed declarations in the new regression tests. A compatibility exception remains for IHDR BPC equal to depth instead of depth minus one, as observed with the FFmpeg writer. SIZ determines the decoded depth. Strict BPC conformance is therefore incomplete.

Ran all 101 compressed inputs from the [ISO 15444-4 Ed.4 electronic insert](https://standards.iso.org/iso-iec/15444/-4/ed-4/en/electronic_insert.zip). 17 matched, 5 differed and 79 were rejected, including 68 outside the core profile, high fidelity Part 1 and JP2 groups.

| Comparison | Outcome |
| --- | --- |
| Class 1 PGX | Exact p0_01, 02, 09, 10, 11, 12, 14 and 16 |
| Maximum absolute sample differences | p0_05 2, p1_02 3, p1_03 1, p1_04 253, hifi_p1_02 28 |
| JP2 | All nine exact in native sample order against FFmpeg for 1–8 and the reference TIFF for 9 |

For p1_04, the system FFmpeg decoder also differed from PGX by up to 253 and was within one level of OMVA after 12-bit alignment. This comparison cannot establish conformance. Class 0 and allowed irreversible error bounds remain unchecked.

Seed 118, FFmpeg 9.1 reversible JP2, random pixels, gray 8/16 and RGB8, widths 5–111, heights 5–101, all five progression orders, random SOP and EPH. 512 exact, zero wrong or rejected. Encoded 512 and checked the first 24 with both FFmpeg and ImageMagick, all exact. Truncation, signed BPC, zero height and signature damage gave 2048 rejections without output, crash or timeout. Harness elapsed 31.48 s, peak child RSS 31992 KiB. Moved header rejection before tile work. Maximum allocation was not exercised.

Isolated module tests passed 26/26 including 1×1 writer metadata. Detected 12/12 injected faults in channel counts, sign, precision, dimensions, palette bounds and stride, colour, box length, transform and depth. Added sign and writer colour assertions after two initial misses. The repository JPEG 2000 verification also passed.

## Sample-exact follow-up to #170

ISO/IEC 15444-4 Ed.4 [electronic insert](https://standards.iso.org/iso-iec/15444/-4/ed-4/en/electronic_insert.zip), 101 compressed inputs. **40 exact, 0 differing, 61 explicitly refused** (previously 17, 5, 79). Counted a refusal only with nonzero status and no output. Raw streams use class 1 PGX, with the reduced p0_08 comparison and first four reference components of p0_13 as prescribed in T.803 (02/2024) B.2.3.1.1 and C.2.3.2. JP2 1–8 were checked against FFmpeg 9.1 native planes, 9 against the TIFF. JPH used corresponding JP2 planes per G.5.2. Exact groups are 13 profile 0, 10 HT profile 0, 9 JP2 and 8 JPH.

### The five differences

T.800 (06/2019) E.1.1.2 equation E-6 leaves the reconstruction parameter selectable. T.803 Tables C.6–C.8 allow nonzero peak error and MSE for these irreversible components. All measured component peaks and MSEs were within those limits. The text does not specify a unique bit-exact PGX rounding path.

| Input | Previous peak / largest component MSE | Path |
| --- | --- | --- |
| p0_05 | 2 / 0.240 | Mixed COC and QCC, reversible fourth component exact |
| p1_03 | 1 / 0.226 | Same, differences confined to irreversible components |
| p1_02 | 3 / 0.700 | 9/7 followed by inverse ICT |
| hifi_p1_02 | 28 / 37.415 | Same at 12 bits |
| p1_04 | 253 / 56.389 | Tile-specific irreversible QCD |

Carry the midpoint once through dequantization, distinguishing a partially coded last plane from fully coded coefficients. T.800 F.3.8 and G-12 to G-14 also expose the previous rounding before ICT. Midpoint changes alone reduced peaks on p0_05 and hifi to 1 and 27 but did not remove the differences. Refuse those feature combinations before tile reconstruction, including other inputs with the same features. No filename exceptions. This is deliberately conservative and loses some previously decodable inputs. It is not a claim that the five violated T.803 or that every irreversible input is now exact.

### Coverage and remaining refusals

Original 79 by first reason were extended capabilities 42, file type 23, precision/sign 4, component count 4, grid origin 3, multiple precincts 1, RGN 1 and tile alignment 1. Implemented an HT-only subset from T.814 (06/2019) §§7–8 and Annexes A–D including the Annex C VLC tables, cleanup and refinement. Support JPH, signed native output, large component counts, precincts, progression changes, registration metadata and reversible Maxshift (T.800 A, B, G, H). Added an explicit reduced-resolution option. Keep the default unsigned API.

| First refusal | Count |
| --- | ---: |
| HT significance propagation leaves uncovered samples | 11 |
| Irreversible ICT | 10 |
| Mixed reversible and irreversible components | 10 |
| Incomplete HT magnitude precision | 9 |
| Nonzero grid origins | 7 |
| Other extended capabilities | 4 |
| Outside the single HT-only coding set | 3 |
| JPX without JP2 compatibility | 3 |
| Tile-specific irreversible quantization | 2 |
| Application-defined JPH colour | 2 |

T.814 §§8.7–8.8 permit precision-limited transcodes. Missing passes cannot be assumed to contain zero residuals. T.801 text was unavailable. Extended JPX, class 0, unreferenced planes and maximum dimensions remain unverified.

### Checks

- The three generated rejection cases and the 257-component acceptance test failed on the previous code. Added signed, midpoint, HT cleanup and refinement checks. All 33 focused Cargo tests and cargo clippy --lib passed.
- Detected 9/9 injected faults in the three feature guards, signed output and API check, lifting colour sign, DC shift, midpoint and HT refinement.
- Seed 118, 512 reversible FFmpeg images were exact. Both FFmpeg and ImageMagick read all 512 generated outputs exactly. Rejected 2,048 corrupt JP2 cases and 2,048 JPH truncations (seed 814) without output, crash or timeout.
- python3 .claude/skills/verify/check.py jpeg2000 passed. Repeated all 101 inputs with the Cargo release example.
