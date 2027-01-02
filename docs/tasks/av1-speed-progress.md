# av1-speed: share native-depth display and reference planes

## Implementation

Keep byte samples for eight-bit streams from block reconstruction through filtering, motion compensation, grain and display. Share immutable finished frames with the reference slots and copy before adding grain. Preserve the word-returning decode API. The IVF example uses decode_native. Reduce per-block metadata, use sliding sums in flat deblocking and guided restoration, recycle output buffers, release dead contexts and split directional enhancement into disjoint row bands. Copy single-reference whole-sample translations directly when neither warp nor blending applies.

## Verification

cargo test --lib av1:: passed 30 tests. The sliding flat kernel was checked against direct weighted sums for all binary perturbations of three edge spans. The component script passed 8, 10 and 12 bits, lossless 130×118 ramps, 384×216 moving tiled sequences, display-order hashes and truncated IVF. Two temporary faults dropped the first byte of each byte plane or swapped the word endianness. Both were detected on the lossless ramps. The initial 127×115 lossless fixture differed from the original data in ffmpeg at byte 14668. Used the even size for the known ramp and separately verified 127×115 video against main and ffmpeg at all three depths.

The timing inputs are 16 frames of testsrc2 at 1920×1080, 30 Hz, yuv420p and yuv420p10le, libsvtav1 preset 10, CRF 32, lp=4, tile-columns=1, tile-rows=1, GOP 8, IVF. Each full frame sequence matched main and ffmpeg 9.1. Linux with a four-CPU quota.

Original is main. Batch groups output conversion. Native adds byte planes and shared display buffers, windows adds sliding sums and smaller block records, bands adds buffer reuse and parallel enhancement. Final adds integer translation copies. Old and new use the original and final IVF parsing and scheduling without output. The intermediate trials and no-output probes link the respective code with unchanged OMVA support using rustc, opt-level 3, fat LTO, one codegen unit and overflow checks.

## CDEF follow-up

The latest change pairs opposite taps on interior blocks, precomputes six relative offsets per block and uses the eight direction weights from the line lengths. Border samples retain the individual neighbour checks. Split the output on eight-row boundaries across up to four scoped workers, with a serial fallback. The input remains immutable. With 12-bit input the absolute constrained sum is at most 24 × 240, so pairing preserves the signed sum and there is still a single rounding step.

31 AV1 unit tests passed in a standalone test build, including the paired kernel against individual neighbours across 8/10/12 bits, all directions, four strength pairs and three chroma grids. Subtracting the second neighbour instead of adding it made exactly the new test fail. In the repository release build, limiting the process to one, two, three and four CPUs with taskset gave the same bytes as main and ffmpeg for all 12 combinations of that limit and 646×418, four-frame 4:2:0 8-bit, 4:2:2 10-bit and 4:4:4 12-bit video. The component test also exercises 646×418 with an uneven band split.

### Trials

Same 16-frame 1080p fixtures and measurement units as below. All entries are medians of elapsed ms / peak RSS KiB / process CPU ms. Here shipping and new refer to the previous sparse-DCT build. Pairs uses paired taps and the line-weight table with two bands. Four changes only the band split. Quads combines both. Trial binaries use the rustc settings below, with the individual neighbour path subsequently factored into a function for differential testing.

Four interleaved runs with raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| shipping | 416.27 / 98582 / 1071.36 | 584.04 / 161102 / 1507.18 |
| pairs | 499.47 / 98532 / 1211.87 | 554.72 / 161322 / 1349.71 |
| quads | 378.64 / 116252 / 981.9 | 523.23 / 178128 / 1365.66 |
| ff | 72.93 / 117200 / 171.02 | 138.87 / 190200 / 307.67 |

Four interleaved runs without output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| new | 426.44 / 95972 / 1083.3 | 567.78 / 160854 / 1481.11 |
| quads-timed | 340.33 / 110412 / 950.49 | 487.2 / 169144 / 1278.92 |
| ff | 56.23 / 82732 / 121.03 | 76.88 / 125206 / 181.81 |

Three interleaved runs with raw output to separate the effects

| Build | 8-bit | 10-bit |
|---|---:|---:|
| shipping | 556.43 / 93476 / 1388.56 | 541.44 / 161016 / 1417.27 |
| four | 392.53 / 118168 / 1091.89 | 585.33 / 177360 / 1529.8 |
| quads | 366.49 / 116640 / 965.86 | 474.79 / 178884 / 1233.37 |

The paired change on its own lost time at 8 bits in the first comparison. Four workers alone lost time at 10 bits in the second. The combination improved both medians in both comparisons, with higher peak RSS than the two-band build. All raw comparisons were byte-identical. The short clips exhibit run-to-run variability.

### Latest build

Seven interleaved runs, excluding other build and test work, same units. Latest uses the repository release build. Latest-timed uses the no-output harness with the latest decoder. Original and old are main. Shipping and new refer to the previous sparse-DCT version. Every raw comparison against main and ffmpeg passed.

All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 843.46 / 182852 / 1783.05 | 905.02 / 188968 / 1861.31 |
| shipping | 456.77 / 98496 / 1168.6 | 580.76 / 161008 / 1528.54 |
| latest | 387.67 / 113556 / 1083.75 | 467.32 / 181676 / 1289.36 |
| ff | 83.18 / 116652 / 189.98 | 118.4 / 192824 / 272.93 |

Ratios to ffmpeg for 8 and 10 bits were 4.66× and 3.95×. Wall time fell 54% and 48% from main and peak RSS fell 38% and 4%.

Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 705.44 / 179264 / 1711.62 | 771.77 / 185048 / 1841.9 |
| new | 441.19 / 98532 / 1168.39 | 527.63 / 158720 / 1430.71 |
| latest-timed | 369.55 / 112972 / 1041.32 | 475.87 / 171616 / 1302.51 |
| ff | 63.68 / 82780 / 138.03 | 79.37 / 125208 / 191.73 |

Ratios to ffmpeg for 8 and 10 bits were 5.80× and 6.00×. Wall time fell 48% and 38% from main and peak RSS fell 37% and 7%. The three-times target remains unmet. The extra workers use more memory than the previous version. Peak RSS remains below main at both tested depths.

## Previous measurements

These tables compare main (original and old), the integer-copy trial (final and whole-null) and the shipped sparse DCT change (shipping and new). The earlier shipping build and the original use the repository release profile. The decode-only runs use a separate IVF harness with identical decoder sources.

Seven interleaved runs per build. Other repository test and build jobs were excluded from the measurement window. Median elapsed ms / peak RSS KiB / process CPU ms. Each process reads the complete file. Raw output goes to tmpfs and is compared byte for byte outside the timed interval. The no-output builds pass every picture to black_box and check the frame count. The ffmpeg no-output run uses the null muxer. The ffmpeg raw run uses the same pixel format with the rawvideo muxer. Ratios use elapsed time, including process startup.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 826.35 / 178760 / 1769.52 | 965.9 / 189512 / 2042.72 |
| final | 433.12 / 98604 / 1102.17 | 763.49 / 161064 / 1966.92 |
| shipping | 470.84 / 98612 / 1155.23 | 607.58 / 161008 / 1565.39 |
| ff | 78.17 / 114436 / 177.63 | 125.85 / 193052 / 311.16 |

Elapsed relative to ffmpeg 9.1 is 6.02× and 4.83× for 8 and 10 bits respectively.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 705.82 / 179132 / 1700.67 | 955.36 / 181532 / 2242 |
| whole-null | 506.09 / 98540 / 1290.24 | 604.52 / 155352 / 1631.2 |
| new | 447.94 / 93616 / 1168.84 | 642.12 / 158660 / 1701.67 |
| ff | 67.71 / 82680 / 144.99 | 92.14 / 125380 / 210.22 |

Elapsed relative to ffmpeg 9.1 is 6.62× and 6.97× for 8 and 10 bits respectively.

Compared with main, the final code reduced raw-output wall time by 43% at 8 bits and 37% at 10 bits. Eight-bit peak RSS fell 45% with raw output and 48% without it. The sparse DCT change improved 10-bit raw and 8-bit decode-only medians in this repeat. It lost time against the integer-copy trial on 8-bit raw and 10-bit decode-only. All tested outputs were byte-identical. Neither depth reached 3×. The final cargo binary also passed the odd-size checks, the six component cases and the 30 existing decoder cases.

## Intermediate trials

Five interleaved runs per build. The end of the HEVC regression script overlapped the start of the 8-bit raw runs. The repository build and test queue was paused throughout. The labels final and new in these trial tables denote the integer-translation version before sparse DCT. Ratios below these tables refer to that intermediate version. Median elapsed ms / peak RSS KiB / process CPU ms. Each process reads the complete file. Raw output goes to tmpfs and is compared byte for byte outside the timed interval. The no-output builds pass every picture to black_box and check the frame count. The ffmpeg no-output run uses the null muxer. The ffmpeg raw run uses the same pixel format with the rawvideo muxer. Ratios use elapsed time, including process startup.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 850.36 / 179444 / 1701.95 | 924.98 / 190140 / 1873.24 |
| batch | 849.09 / 180992 / 1904.06 | 758.86 / 184540 / 1743.05 |
| native | 624.3 / 107424 / 1377.91 | 702.81 / 193048 / 1602.75 |
| windows | 617 / 100604 / 1341.83 | 666.61 / 177956 / 1561.1 |
| bands | 528.33 / 98392 / 1309.09 | 567.45 / 160888 / 1554 |
| final | 507.99 / 98688 / 1251.72 | 589.96 / 159740 / 1510.25 |
| sparse | 490.57 / 98792 / 1162.42 | 513.98 / 161028 / 1312.98 |
| ff | 90 / 119708 / 173.63 | 108.52 / 193012 / 259.06 |

Elapsed relative to ffmpeg 9.1 is 5.64× and 5.44× for 8 and 10 bits respectively.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 667.17 / 178528 / 1592.62 | 725.15 / 184560 / 1723.32 |
| new | 565.27 / 96484 / 1422.02 | 644.96 / 150484 / 1550.19 |
| ff | 67.28 / 82664 / 137.1 | 78.03 / 125664 / 179.6 |

Elapsed relative to ffmpeg 9.1 is 8.40× and 8.27× for 8 and 10 bits respectively.

Sparse is the accepted follow-up to the integer-translation version. Skip zero pairs in an inverse rotation and fill DC-only DCT lines with the single rounded cosine product. The sparse raw trial matched every byte. It reduced median wall time at both depths, especially 10 bits. Grouped writes alone barely changed 8-bit timing. Native storage and parallel enhancement gave larger savings. The integer translation shortcut alone increased 10-bit wall time.

## Earlier runs with background tests

One run per build during other builds and tests. These are provisional and noisy. The five-run table above supersedes these preliminary measurements. Median elapsed ms / peak RSS KiB / process CPU ms. Each process reads the complete file. Raw output goes to tmpfs and is compared byte for byte outside the timed interval. The no-output builds pass every picture to black_box and check the frame count. The ffmpeg no-output run uses the null muxer. The ffmpeg raw run uses the same pixel format with the rawvideo muxer. Ratios use elapsed time, including process startup.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 4109 / 179420 / 3490.52 | 2444.74 / 183632 / 2310.17 |
| batch | 2529.22 / 184808 / 2353 | 2560.29 / 155816 / 2373.17 |
| native | 1549.63 / 110776 / 1866.13 | 1873.85 / 192864 / 2390.58 |
| windows | 2068.31 / 106140 / 1811.93 | 2259.27 / 177924 / 2701.16 |
| bands | 2077.39 / 97988 / 1908.99 | 2133.19 / 165292 / 2091.61 |
| final | 1462.93 / 102644 / 1382.75 | 1845.78 / 170704 / 1886.18 |
| ff | 604.02 / 118996 / 366.1 | 619.28 / 199152 / 427.48 |

Elapsed relative to ffmpeg 9.1 is 2.42× and 2.98× for 8 and 10 bits respectively.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 2505.71 / 187092 / 1910.87 | 3360.11 / 182572 / 2213.59 |
| new | 2013.92 / 98412 / 1430.15 | 2233.94 / 158604 / 2000.18 |
| ff | 247.24 / 82908 / 150.17 | 408.45 / 125008 / 206.96 |

Elapsed relative to ffmpeg 9.1 is 8.15× and 5.47× for 8 and 10 bits respectively.

Linux only. The timing builds use the repository release profile. The full repository checks use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

The three-times goal is not established across the tested modes. No exhaustive bitstream equivalence proof or new official-vector run. The word API still widens eight-bit frames. Timing on long streams and other machines remains unverified. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://aomediacodec.github.io/av1-spec/av1-spec.pdf (AV1 sections 7.11 to 7.18)

## Repository checks

After the CDEF change, on Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py av1-speed passed (1/1) with the pinned ffmpeg toolchain. The existing python3 tests/av1/run_tests.py suite also passed all 30 reported cases again with the local test profile, including film grain, super-resolution, loop restoration, profiles, repeated headers and damaged packets.
