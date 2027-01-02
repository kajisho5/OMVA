# hevc-speed: keep eight-bit reconstruction and references in bytes

## Implementation

Specialize samples once per picture, including wavefront borders, prediction, hashing and filtering. Keep the Frame and Luma word APIs, widening only on demand. Add display-order pictures and a cropped planar output path. Compact depth and QP in the block grid, traverse edges in row order, reuse coefficient scans and combine equal and opposite inverse-transform factors before rounding. Mark all predicted components available in the same block update. No arithmetic precision changes.

## Verification

cargo test --lib hevc:: passed 30 tests including all transform frequencies, offsets, unequal depths and agreement between planar, frame and luma output. Ran the new component test cases at 8, 10 and 12 bits with 146×114 lossless ramps and 640×360 moving patterns. All six passed, including picture hashes, raw byte equality, frame counts and rejection of truncated input. Two temporary faults dropped the first byte of every row or reversed word endianness. The test failed on the 8-bit and 10-bit ramps respectively.

The timing inputs are 12 frames each of testsrc2 at 1920×1080, 30 Hz, yuv420p and yuv420p10le, libx265 veryfast, pools=3, frame-threads=2, wpp=1, bframes=3, keyint=24, Annex B. Each full output matched main and ffmpeg 9.1. Linux with a four-CPU quota.

Original is main before edits. Batch groups writes. Packed additionally uses native-width planes. Direct streams stored pictures. Grid adds compact block metadata and row-order deblocking. Dct adds scan reuse and symmetric inverse transforms. Serial disables wavefront workers on top of dct and was left out because the gain was inconsistent. Final adds the combined readiness update to dct. Old and new are main and final without output. Intermediate grid, dct, serial and no-output trials link the corresponding decoder and unchanged OMVA support code with rustc using opt-level 3, fat LTO, one codegen unit and overflow checks.

## Fractional motion follow-up

Skip zero filter coefficients and use equal-length slices for the horizontal and vertical dot products. The sum of absolute coefficients is at most 112 per pass. Even 65535 × 112 × 112 fits a signed 32-bit integer before any downshift. Expressing these bounded operations with wrapping arithmetic removes per-lane overflow checks without changing their values. A test checks the bound for every phase. In a scratch build, changing the middle luma phase to keep its sum at 64 while raising its absolute sum to 116 failed filter_phases as intended.

Seven interleaved full-file runs, without competing test or build jobs. Same Linux host, 1080p clips and methods as below. Median elapsed ms / peak RSS KiB / process CPU ms. In these two tables original and old denote main, final and new denote the previous readiness change, fir and fir-null use the new interpolation code in the isolated rustc builds described below. All raw outputs including ffmpeg 9.1 matched byte-for-byte.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 428.91 / 171844 / 840.1 | 411.21 / 164280 / 770.48 |
| final | 326.26 / 98168 / 518.35 | 340.91 / 143528 / 627.63 |
| fir | 258.64 / 99644 / 411.77 | 373.45 / 153676 / 557.72 |
| ff | 102.55 / 110312 / 168.77 | 143.82 / 162000 / 240.63 |

Ratios to ffmpeg for 8 and 10 bits were 2.52× and 2.60×. Wall time fell 40% and 9% from main and peak RSS fell 42% and 6%. The change lost 32.54 ms against the preceding 10-bit raw build despite using less CPU time. Eight-bit raw RSS increased slightly against the preceding build.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 345 / 167340 / 543.78 | 363.22 / 171176 / 634.11 |
| new | 239.76 / 97208 / 380.61 | 372.92 / 152924 / 597.4 |
| fir-null | 210.76 / 101408 / 345.31 | 275.6 / 146520 / 458.79 |
| ff | 76.04 / 91620 / 115.44 | 128.43 / 126740 / 183.79 |

Ratios to ffmpeg for 8 and 10 bits were 2.77× and 2.15×. Wall time fell 39% and 24% from main and peak RSS fell 39% and 14%. The earlier 10-bit regression did not recur with these changes. All four medians were below 3× for this short fixture. These results do not establish the ratio for arbitrary streams.

### Repository release build with raw output

A further seven interleaved runs after the test jobs finished. Firmain is the new Cargo release example, including fractional motion changes. Both depths matched main and ffmpeg on every output byte. The previous final and the original are also Cargo release builds.

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 486.57 / 169652 / 835.27 | 391.27 / 170736 / 706.75 |
| final | 274.68 / 101372 / 465.91 | 342.43 / 146600 / 551.49 |
| firmain | 230.97 / 100832 / 395.59 | 285.05 / 145264 / 501.8 |
| ff | 173.6 / 112664 / 255.9 | 134.89 / 163952 / 222.07 |

Ratios to ffmpeg for 8 and 10 bits were 1.33× and 2.11×. Wall time fell 53% and 27% from main and peak RSS fell 41% and 15%. In this run the 10-bit change improved on the earlier build too. The ffmpeg 8-bit median changed from 102.55 ms to 173.60 ms between runs, so the ratio is sensitive to host timing. Both sets of measurements are retained.

## Previous measurements

Five interleaved runs per build. Other repository test and build jobs were excluded from the measurement window. Median elapsed ms / peak RSS KiB / process CPU ms. Each process reads the complete file. Raw output goes to tmpfs and is compared byte for byte outside the timed interval. The no-output builds pass every picture to black_box and check the frame count. The ffmpeg no-output run uses the null muxer. The ffmpeg raw run uses the same pixel format with the rawvideo muxer. Ratios use elapsed time, including process startup.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 414.85 / 173528 / 772.11 | 392.3 / 172992 / 773.84 |
| batch | 457.39 / 177480 / 801.79 | 383.95 / 178136 / 662.85 |
| packed | 330.24 / 108148 / 550.56 | 349.31 / 173784 / 633.56 |
| direct | 321.74 / 122616 / 540.77 | 360.58 / 168788 / 621.14 |
| grid | 298.33 / 96724 / 493.69 | 382.64 / 140320 / 610.55 |
| dct | 343.55 / 101024 / 610.83 | 337.21 / 147556 / 579.16 |
| serial | 331.69 / 91612 / 469.83 | 431.53 / 137892 / 652.54 |
| final | 381.5 / 98528 / 602.31 | 369.05 / 152420 / 613.97 |
| ff | 111.36 / 116636 / 177.16 | 135.2 / 174344 / 243.17 |

Elapsed relative to ffmpeg 9.1 is 3.43× and 2.73× for 8 and 10 bits respectively.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 364.98 / 175964 / 559.54 | 368.38 / 168544 / 673.67 |
| new | 256.4 / 94744 / 420.31 | 414.38 / 153580 / 644.41 |
| ff | 88 / 91512 / 123.28 | 124.77 / 121040 / 180.24 |

Elapsed relative to ffmpeg 9.1 is 2.91× and 3.32× for 8 and 10 bits respectively.

Eight-bit decode without output met 3× on this clip. Ten-bit decode without output regressed from 368.38 to 414.38 ms despite lower CPU time. Raw output improved at both depths, with 8-bit peak RSS down 43%. Batching alone lost time at 8 bits. The grid trial was fastest at 8 bits, while the DCT trial was fastest at 10 bits. Neither disabling wavefronts nor combining readiness updates gave a repeatable gain across formats and runs. The 8-bit final raw runs spanned 265.55 to 550.49 ms. These short clips do not establish a general speed ratio.

## Earlier runs with background tests

Three interleaved runs per build during other builds and tests. These are provisional and noisy. The isolated table above supersedes these preliminary measurements. Median elapsed ms / peak RSS KiB / process CPU ms. Each process reads the complete file. Raw output goes to tmpfs and is compared byte for byte outside the timed interval. The no-output builds pass every picture to black_box and check the frame count. The ffmpeg no-output run uses the null muxer. The ffmpeg raw run uses the same pixel format with the rawvideo muxer. Ratios use elapsed time, including process startup.

### Initial raw output trials

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 1255.71 / 174932 / 1033.08 | 452.37 / 172220 / 809.01 |
| batch | 1604.43 / 163120 / 849.7 | 457.83 / 167328 / 632.72 |
| packed | 1376.75 / 114144 / 712.52 | 454.07 / 168576 / 694.48 |
| direct | 820.07 / 116072 / 563.88 | 480.6 / 171964 / 710.9 |
| grid | 1139.38 / 100592 / 729.75 | 387.92 / 157516 / 644.07 |
| dct | 779.02 / 98896 / 540.35 | 406.89 / 157516 / 657.02 |
| ff | 240.17 / 110276 / 162.86 | 142.21 / 168660 / 240.54 |

Peak RSS in these early runs can include the comparison process holding a previous frame sequence. Use the final raw comparison for memory.

### Wavefront trial

| Build | 8-bit | 10-bit |
|---|---:|---:|
| dct | 311.61 / 99716 / 510.41 | 560.88 / 157748 / 869.44 |
| serial | 401.3 / 88268 / 547.59 | 396.21 / 157748 / 605.7 |

Peak RSS in these early runs can include the comparison process holding a previous frame sequence. Use the final raw comparison for memory.

### All frames to raw output

| Build | 8-bit | 10-bit |
|---|---:|---:|
| original | 1423 / 170732 / 806.93 | 1479.48 / 180708 / 853.43 |
| final | 1566.54 / 105620 / 732.26 | 1152.44 / 137824 / 665.57 |
| ff | 289.63 / 113516 / 170.71 | 488.53 / 168132 / 260.95 |

Elapsed relative to ffmpeg 9.1 is 5.41× and 2.36× for 8 and 10 bits respectively.

### Decode without writing pictures

| Build | 8-bit | 10-bit |
|---|---:|---:|
| old | 1418.28 / 172036 / 807.57 | 1751.56 / 174512 / 935.36 |
| new | 1287.58 / 101916 / 694.13 | 1107.23 / 142652 / 709.25 |
| ff | 280.77 / 91560 / 155.02 | 325.79 / 126604 / 182.01 |

Elapsed relative to ffmpeg 9.1 is 4.59× and 3.40× for 8 and 10 bits respectively.

Linux only. The timing builds use the repository release profile. The full repository checks use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Only the latest tested short 1080p runs met the three-times goal across all measured modes. Only the generated clips and repository tests have been checked for byte identity. Timing on other encoders, long streams and other machines is unverified. Callers requesting a word frame or borrowed word luma still pay for widening. Mixed-depth pictures use word storage. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.itu.int/rec/T-REC-H.265/en (H.265, clauses 8.4 through 8.7 and D.3.20)

## Repository checks

On Linux, cargo test passed (699 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py hevc-speed passed (1/1) with the pinned ffmpeg toolchain. The existing python3 tests/hevc/run_tests.py suite passed with 55 OK reports, including 20,000 mutated streams. Thirteen mutations still produced output. The longest case took 49 ms in the earlier run. After the fractional motion update all repository checks above passed again, including all 55 existing reports, with 13 of 20,000 mutations producing output and a longest case of 108 ms.
