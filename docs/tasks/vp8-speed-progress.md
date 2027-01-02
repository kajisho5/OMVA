# VP8 decode speed

## Changes and scope

Starting point c796241. This is the VP8 half of the MPEG-2 and VP8 speed request. Only the VP8 decoder, its standalone example, task runner and this record change. No program integration.

- Keep pictures and references as bytes throughout, avoid a second crop copy on the unshared path and buffer the Boolean decoder without implicit zero padding.
- Read the mode plane first. Pipe coefficient rows to reconstruction in order, passing the nine nonzero flags between partition readers in groups of 12 columns. Reuse bounded row storage and retain Y2 across split blocks. Retry serially on parallel errors. When the mode stream fails, check preceding tokens to preserve the earliest error in raster order.
- Compact coefficients, shortcut DC-only transforms, reuse prediction strips and handle interior motion samples without repeating edge calculations. Process chroma and luma filtering independently on large pictures, preserving edge order in each plane.
- Basis: [RFC 6386, text of sections 7–19](https://www.rfc-editor.org/rfc/rfc6386.html#section-7). No external decoder source or reference implementation used.

## Verification

- [WebM test data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp8): 62 IVF streams, all 1,932 shown frames match published frame MD5s and the previous decoder. For four files with I420 tags, changed only the FourCC in temporary IVF headers to VP80. Used the per-frame sizes in the digest lists for resolution changes.
- Independently compared raw output length and SHA-256 with main and FFmpeg 9.1 on 16 generated streams, including 4K. All 1,060,623,360 bytes accounted for with matching hashes.
- 6,144 additional seeded packet mutations against main (bit flips, truncations, deletions, duplications). 2,887 rejected, no difference in acceptance, displayed planes, frame metadata or errors. The initial parallel version changed 128 error messages. A regression case with two short partitions reported bit 256 before the fix and bit 8 after, as on main.
- Tests also compare buffered decisions to serial bits, DC shortcuts to both transform passes, motion to two clipped passes, edge strips to individual segments and worker output to serial rows.
- Ten isolated faults in disposable copies, clean control passed and all ten failed tests. Changing interval equality or shifting refill by one failed buffered_intervals_match_serial_bits. Ignoring token context failed token_context_and_scan. Changing the Walsh bias failed dc_values_match_both_passes. Clearing Y2 after a split skip failed skip_leaves_y2_context_only_for_split_blocks. Lowering the interpolation bias failed predictions_match_two_clipped_passes. Changing either of two filter rounding biases independently failed strips_match_segments. Reusing row zero failed token_rows_and_worker_errors. Incrementing the source index failed zero_intervals.

## Timing method

Linux x86-64, AMD EPYC 9V74, four CPUs, Rust 1.101. Standalone rustc -C opt-level=3 -C codegen-units=1 -C overflow-checks=yes. Median wall seconds in five rotating runs. Timed IVF traversal and full decode in memory with black-boxed output. FFmpeg 9.1 uses -benchmark -threads 1 or 0 -f ivf -i FILE -fps_mode passthrough -f null - and reports rtime. Different front ends, no pixel output to disk. All pictures including hidden references are decoded.

1080p testsrc2, libvpx realtime at 25 Hz, 15 Mb/s, two encoder threads, cpu-used 5 and four slices. The last case uses one token partition, 30 Hz, 5 Mb/s, three threads and cpu-used 6.

| Frames, profile | Main | This branch | FFmpeg one | FFmpeg auto | Ratio to auto |
|---|---:|---:|---:|---:|---:|
| 4, 0 | 0.05847 | 0.02492 | 0.023 | 0.021 | 1.19 |
| 4, 1 | 0.05395 | 0.02208 | 0.022 | 0.017 | 1.30 |
| 60, 0 | 0.87122 | 0.34769 | 0.361 | 0.141 | 2.47 |
| 60, 1 | 0.99863 | 0.39262 | 0.366 | 0.146 | 2.69 |
| 60, 2 | 0.81639 | 0.35634 | 0.325 | 0.129 | 2.76 |
| 60, 3 | 0.76689 | 0.32974 | 0.329 | 0.146 | 2.26 |
| 60, single partition | 0.55050 | 0.26993 | 0.156 | 0.100 | 2.70 |

**The 2x target is missed on all five longer inputs.** Time fell by 51–61% relative to main. Short-run timings include initialization and have millisecond resolution for FFmpeg. In a separate five-run series before the error-order fix, long ratios were 3.11, 2.52, 2.35, 2.30 and 3.71. Host scheduling varies.

Intermediate three-run medians for profile 0 and single partition respectively: buffered reader, residual and crop changes 0.632/0.367 s, adding prediction and filtering 0.569/0.302, initial partition pipeline 0.381/0.272, compact cached rows 0.409/0.248. The cache did not consistently help both. In separate contended trials, spinning improved one case from 0.928 to 0.528 but regressed profile 2 from 0.351 to 1.120, so was dropped. Groups of 6/12/24/40/60 columns took 0.666/0.685/0.739/0.787/0.789 on profile 0 and 0.664/0.613/0.727/0.545/0.627 on profile 2. No consistent win over 12.

## Commands and remaining checks

- cargo test passed 1,105 tests. cargo clippy and cargo clippy --examples passed. cargo test --example vp8_speed passed the 4,096 sync corruptions.
- python3 .claude/skills/verify/check.py vp8-speed vp8 passed both components. The task runner compared 116 displayed frames in 20 generated streams to FFmpeg n9.1, covering 16 profile/partition combinations, odd dimensions, a known grey signal, hidden frames and 4K. It rejected 4,104 distinct damaged packets (512 early cuts, 3,584 later cuts and eight individual token truncations), checked repeat diagnostics and preserved existing output on failure.
- Unverified: other operating systems and CPUs, all possible streams, forced OS thread-creation failures. The one-partition entropy path and reference-dependent frame reconstruction still limit sustained throughput. Resume performance work with the long cases above.
