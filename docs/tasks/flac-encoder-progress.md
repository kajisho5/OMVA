# flac-encoder progress

## Stage 1 — RFC 9639

Read interleaved signed PCM with sign extension and write STREAMINFO including MD5, coded frame numbers, CRC-8 and CRC-16. Choose independent, left-side, side-right or mid-side stereo by encoded bit cost. Subframes consider constant, verbatim, fixed prediction up to order four, integer LPC and wasted bits. Search both Rice methods and escaped partitions up to partition order eight.

The generated script passed 137 cases using the existing flac_decode and pinned FFmpeg 9.1, checking decoded bytes, total samples, sample rate, channels, bit depth and independent MD5. Cases include every depth from 4 to 32, one to eight channels, rate and block size variants, short last frames, 33-bit side arithmetic and frame numbers crossing 127. No decoder changes.

## Stage 2 — Performance and robustness

Process independent frames in order with a bounded worker pool. Stop pricing a Rice parameter when the quotient savings no longer cover the extra remainder bits. Specialize LPC windows. All 3,060 isolated subframe comparisons were byte-identical. Whole-file wall time fell 26.4–52.4% here, but CPU time did not consistently improve and the encoder still loses to FFmpeg on some inputs. The same-quality file sizes were slightly smaller in this synthetic set.

Two seconds each of integer PCM ramps with channel-specific slopes, changing amplitude and deterministic noise (32-bit LCG). CLI wall/CPU milliseconds are separate medians of three warmed runs per tool, including startup and file I/O. FFmpeg n9.1-7-gb19b76de55-20261130 uses `-compression_level 5 -metadata_header_padding 0` with default threads and `-threads 1`. The host is shared. FFmpeg decoded every tool’s output exactly to the input PCM, and both OMVA versions emitted identical bytes.

| kHz | ch | bits | before | after | FFmpeg | FFmpeg 1 | OMVA bytes | FFmpeg bytes |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 48 | 2 | 16 | 35.34/34.54 | 26.01/38.12 | 23.71/24.06 | 24.42/23.22 | 216,796 | 221,806 |
| 48 | 2 | 24 | 57.87/52.63 | 34.19/51.73 | 25.80/25.99 | 22.94/23.41 | 397,592 | 408,589 |
| 96 | 2 | 16 | 173.05/77.67 | 95.66/72.23 | 127.17/44.78 | 64.77/42.91 | 405,795 | 408,645 |
| 96 | 2 | 24 | 217.32/88.59 | 134.32/84.41 | 144.32/45.57 | 91.25/23.97 | 766,503 | 782,292 |
| 48 | 6 | 16 | 153.27/62.37 | 73.03/61.69 | 87.42/27.53 | 85.69/28.83 | 654,267 | 667,096 |
| 48 | 6 | 24 | 149.15/82.18 | 90.90/82.13 | 97.52/31.65 | 93.35/33.80 | 1,194,776 | 1,232,076 |
| 96 | 6 | 16 | 141.89/135.01 | 78.03/124.06 | 34.99/36.14 | 43.39/37.94 | 1,221,653 | 1,228,527 |
| 96 | 6 | 24 | 171.29/168.55 | 103.05/169.79 | 46.10/46.35 | 44.15/46.15 | 2,301,624 | 2,357,446 |

### FLAC encoder robustness and planted faults

A synthetic CLI matrix of 371 inputs included every combination of depth 4–32 and channel count 1–8, twenty rates spanning 1 to 1,048,575 Hz, single-sample through multiblock streams, boundary lengths around 16, 256 and 4096, and long 32-bit stereo signals. The existing flac_decode CLI reproduced signed, sign-extended little-endian PCM. FFmpeg n9.1 with CRC checks reproduced the equivalent left-justified signed 32-bit PCM. Every comparison passed in both decoders, and Python's independent MD5 matched each STREAMINFO digest.

Two optimized Rust runs with overflow checks and a 600,000 KiB process address-space limit each processed 30,000 changed inputs. Samples included extremes, constants, polynomial ramps, signed noise, correlated channels, quantized values and abrupt sign changes. Each group contained 3,000 trials.

|Change|Accepted|
|---|---:|
|Out-of-range sample rate|0|
|Out-of-range channel count|0|
|Out-of-range depth|0|
|Truncate PCM|467|
|Flip a high bit|1830|
|Flip an arbitrary bit|2297|
|Repeat a PCM suffix|505|
|Change, exchange, repeat, insert or delete bytes|1402|
|Reinterpret the number of channels|1016|
|Reinterpret sample depth|2612|

An independent input check tested sign extension, interleave alignment and parameter bounds. Both runs agreed with all 30,000 expected results. The 19,871 invalid calls returned errors. Every one of the 10,129 accepted streams passed metadata, CRC and independent MD5 checks and decoded byte-exactly with the existing flac_decode executable. The two output logs matched byte for byte, as did the earlier encoder snapshot. The ten-second per-call limit was never reached. Long inputs near the 36-bit sample count ceiling were not allocated.

The final build measured 30.63 ms maximum encoder time and 9,984 KiB peak RSS.

## Stage 3 — Repository checks

On Linux, cargo test passed 711 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py flac_encoder passed with the pinned FFmpeg 9.1 build in 13.5 s for the comparison script. The final optimized subframe code also passed a targeted rerun of 12 library tests and Clippy.

## Next

Review the draft and the documented coverage limits.
