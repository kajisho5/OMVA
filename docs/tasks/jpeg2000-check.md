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
