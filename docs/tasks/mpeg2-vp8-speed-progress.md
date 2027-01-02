# MPEG-2 decoder speed

MPEG-2 half of item 3, based on main `e7df6cc`. VP8 is separate. Source: [ITU-T H.262 (02/2000)](https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.262-200002-S!!PDF-E&type=items), §§6.1.2, 6.2, 7.2–7.6 and Annexes A and B. No other implementation source used.

## Implementation

* Dispatch whole slices to bounded, scoped workers only for large frame pictures with one slice per row. Each worker gets disjoint rows of the byte planes and starts its own predictors. Field pairs, split rows and incomplete slices retain the general raster reader, including its first error and missing-reference behaviour.
* Read prefixes in eight-byte groups and use bounded bit lookahead with short codebooks and a second table for long coefficient codes. Pair symmetric IDCT outputs and prove the range for a 32-bit pass, falling back to the wide sum for large coefficients. Keep the existing two rounding steps.
* Write predictions directly to the destination at the proper field stride. Keep a temporary block when a second field reads from the first field of the same picture. Reuse unshared output planes for display cropping. All pixels and references stay in bytes.

## Timing and memory

All five complete 60-picture 1080p cases met the 2× target. Linux x86-64, AMD EPYC 9V74, four CPUs of quota. Medians of five rotating runs in seconds, Rust 1.101 opt-level 3, one codegen unit, overflow checks on. Timed the elementary decoder from memory through the display-order callback with a black box, including reference management and cropping. Compared with FFmpeg n9.1-7-gb19b76de55-20261130 `-benchmark -threads 0 -f mpegvideo -i input.m2v -fps_mode passthrough -f null -` real time and a one-thread run. This includes FFmpeg null output overhead. RSS in KiB from separate wait4 runs.

|1080p testsrc2|main|new|FF one thread|FF auto|new / auto|RSS main → new|
|---|---:|---:|---:|---:|---:|---:|
|4:2:0 I/P/B|0.58049|0.10557|0.140|0.083|1.27×|17496 → 14688|
|4:2:2 I/P/B|0.65239|0.12758|0.152|0.081|1.58×|22284 → 18416|
|4:2:0 I only|0.46009|0.10403|0.202|0.093|1.12×|15788 → 12812|
|4:2:0 field coding tools|0.45872|0.08092|0.126|0.069|1.17×|17556 → 14844|
|4:2:0 I/P/B q10|0.34710|0.06390|0.082|0.047|1.36×|15024 → 12120|

Generate at 30 Hz, 4 encoder threads, GOP 15, 2 B pictures, q4 except as indicated. The field case uses +ildct+ilme. Also measured two short 6-frame 25 Hz 1080p cases: 4:2:0 0.07570 → 0.03134 vs 0.070 auto, 4:2:2 0.07117 → 0.01744 vs 0.025 auto. Start-up and CPU scheduling are particularly visible on short inputs. Use `cargo run --release --example mpeg2_speed -- --bench input.m2v` or supply input and output paths for raw YUV.

In a second five-run sweep, cumulative 4:2:0 and 4:2:2 I/P/B times for rows and cropping were 0.16360 and 0.21562 s. With start codes, bit lookahead and preliminary motion changes these were 0.12952 and 0.18458. Direct prediction reduced them to 0.11412 and 0.14327. The final VLC and transform version measured 0.08098 and 0.12011. A separate sign-expanded VLC table changed CPU time on two streams from 287 to 308 ms and 249 to 245 ms. It was dropped. Per-row function pointers gave 2.414 ms mixed and 2.753 ms diagonal prediction versus 0.747 and 0.743 ms with fixed-width selection on 1920×1088 synthetic regions.

## Verification

* SHA-256 of 1,075,422,048 decoded bytes across 26 streams matched main and FFmpeg 9.1 in every case, including the five 60-frame measurements. No picture omitted. 120 generated test frames also matched all 46,474,848 decoded samples with maximum error zero. Twelve use known constant blocks. The Annex A transform tests check against the cosine formula.
* 200,000 generated block trials matched main including predictor state, bit positions and 32,980 errors. Motion tests include all differentials and 4,500 shapes and offsets. Separate-row decoding matches the parallel image. Two corrupted rows return the earlier error.
* Rejected 2,048 distinct entropy truncations and 256 misplaced extensions. Existing output survived a late failure. Of another 6,144 flips, truncations, deletions and insertions, 4,818 were rejected. No differences from main in acceptance, output, or error messages. No panic or hang.
* Ten deliberate faults in scratch copies all failed tests. Bit selection, an off-by-one prefix tail and nonzero empty reads failed the bit and boundary checks. Wrong chroma crop width failed the plane test. A wrong row DC predictor and ignoring worker failures failed the row comparison. Off-by-one diagonal and half-sample rounding failed interpolation. A modified cosine constant and the wrong odd-term sign failed the matrix comparison.
* `cargo test` passed 1,002 tests. `cargo test --example mpeg2_speed`, `cargo clippy` and `cargo clippy --examples` passed. `python3 .claude/skills/verify/check.py mpeg2-vp8-speed mpeg2` passed both components using the pinned FFmpeg 9.1.

No official conformance set, independent IEEE 1180 certification, macOS or Windows results. These measurements use generated signals. The exact user benchmark material was unavailable.
