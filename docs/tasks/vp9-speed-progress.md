# VP9 decoder speed

## Changes from main e7df6cc

* Store 8-bit planes, prediction scratch and reference pictures as bytes. `Decoder::decode_native` returns shared native planes. The existing `decode` interface converts only at the caller boundary to preserve its word planes. A hidden intra picture can refresh just a subset of the eight slots across a depth change.
* Compact the neighbour grid, reuse column buffers, crop in place, stop searching after both motion candidates, and evaluate translated blocks in equal-phase groups with separate rounding and clipping in each pass.
* Buffer Boolean input, precompute coefficient contexts, reuse residual storage, specialize DC and inverse transforms and evaluate four cosine columns together at 8 bits. Validate intermediate precision before returning the result.
* Gather vertical and horizontal filter decisions together. Filter eight lanes at a time in raster order and run independent planes concurrently on large pictures. Preserve both picture order and the reduction of per-tile symbol counts.
* Added a native IVF example with a raw output mode and a decode-only timer. No program integration or changes to shared files.

Source: [WebM VP9 Bitstream & Decoding Process Specification v0.7](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6–9 and Annex B. Inputs include the public [WebM test data](https://storage.googleapis.com/downloads.webmproject.org/test_data/libvpx/). No other codec source was used.

## Correctness and failure tests

* Compared main and the optimized decoder over all 727 VP9 test files with published MD5 lists, including valid prefixes on failure. All 8,701 displayed pictures had identical per-picture digests. All reported errors, byte positions and tile positions were identical. Against the supplied lists, 536 passed and 191 did not (121 ended in an error and 70 differed without one). The three-layer SVC list uses only the highest spatial layer. These are the same discrepancies on main. The 121 errors comprise 70 bitstream overruns, 40 nonzero Boolean padding errors, seven dequantized coefficient limits, three transform precision limits and one truncated superframe index. Preserving main output takes precedence in this patch.
* Also compared the first 24 packets of each of the other 19 long streams to main. All 456 displayed pictures matched by stream SHA-256. Did not run these 19 to the end.
* Raw SHA-256 matched both main and FFmpeg 9.1 on eight additional runs: four 12-picture 1080p and 2160p inputs at 8 and 10 bits, three 48-picture 1080p prefixes with different tile configurations, and one complete 72-picture 1080p signal. The original word API also matched the 1080p 12-picture hashes.
* Generated 24 odd-size combinations of sampling, precision and lossless/lossy coding, compound prediction and 1080p tiled inputs. All 196 pictures matched FFmpeg 9.1. The lossless cases also matched their input. Eight pictures across depth changes and redisplays matched the known source. Independent tests cover scalar filter equations, two-pass interpolation, coefficient scans, bit-serial decoding and transform precision. The four-lane inverse is checked against scalar columns, including invalid intermediate values.
* Rejected 3,068 distinct truncated chunks, 2,048 distinct invalid sync codes and four broken IVF files. The four output files retained their previous contents. An additional 5,000 packet perturbations by flips, deletions, duplications and swaps gave 4,898 errors and 102 decodes, zero panics or timeouts. A perturbation can still encode a valid stream.
* All eight deliberate errors in scratch copies were detected. Changing the Boolean split equality failed the serial-reader check. Rounding a coefficient probability up failed the pivot check. Doubling the transform limit failed the intermediate-precision test. Reusing the first coefficient neighbour twice failed the direct scan. Changing the DC shift cap failed the two-pass DC check. Off-by-one rounding in the narrow filter and the interpolator failed their scalar comparisons. Summing the wrong branch count failed serial versus column decoding.
* `cargo test` passed 1,002 tests, including 35 VP9 unit tests. `cargo clippy` and `cargo clippy --examples` passed without warnings. `cargo test --example vp9_speed`, `python3 .claude/skills/verify/check.py vp9-speed` and `python3 .claude/skills/verify/check.py vp9` all passed with the pinned FFmpeg build.

## Timing

Linux x86-64, AMD EPYC 9V74, four CPUs of quota. Median wall seconds of five runs, rotating order. Rust 1.101, opt-level 3, one codegen unit, overflow checks on. Timed all packets in memory through the decoder including hidden pictures and consumed outputs without writing files. FFmpeg n9.1-7-gb19b76de55-20261130 used `-benchmark -threads 0 -f ivf -i input.ivf -fps_mode passthrough -f null -` (rtime, also measured with one thread). This includes FFmpeg's null output path. Shared host scheduling varies.

|1080p input|main|native|word API|FF one thread|FF auto|native / auto|
|---|---:|---:|---:|---:|---:|---:|
|8-bit 12|0.3525|0.0925|0.0989|0.0760|0.0440|2.10×|
|10-bit 12|0.3401|0.1195|0.1243|0.0840|0.0680|1.76×|
|1×1 48|3.3426|0.4461|0.4699|0.1140|0.1130|3.95×|
|1×4 48|1.4656|0.2696|0.2860|0.0990|0.1110|2.43×|
|1×4 FPM 48|1.5544|0.2946|0.3357|0.1240|0.0670|4.40×|
|8-bit 72|2.2406|0.5700|0.5592|0.4930|0.2590|2.20×|

The 12-picture testsrc2 signals use 24 Hz, GOP 6, CRF 27, 4×2 tiles and realtime speed 6. The 72-picture testsrc2 uses 30 Hz, GOP 72, CRF 25, four columns and realtime speed 5. Both use row MT, three encoder threads and zero lookahead. The 48-picture prefixes are from the WebM 1920×1080 BBB benchmarks at 2581, 2586 and 2304 kb/s. They do not represent a full film.

|Cumulative implementation on 12 pictures|8-bit s|10-bit s|
|---|---:|---:|
|main|0.3525|0.3401|
|native planes|0.3367|0.3423|
|motion interpolation|0.3149|0.3111|
|first grouped filter|0.2905|0.2911|
|first transform and entropy pass|0.2450|0.2817|
|packed grid, plane workers and revised kernels|0.1292|0.1851|
|column storage and in-place crops|0.0950|0.1574|
|also reuse whole-picture grid|0.1035|0.1176|
|four-column transform|0.0925|0.1195|

* Peak RSS for 8-bit 12 in KiB: main 61104, native 19380, word API 23344.
* Peak RSS for 10-bit 12 in KiB: main 61048, native 31564, word API 31388.
* Peak RSS for 8-bit 72 in KiB: main 74104, native 25640, word API 29856.

A single-column filter pipeline tried in scratch measured 0.4700 s versus 0.4710 s in a paired five-run sweep and was slower under contention. A four-row transform variant varied from 0.4336 versus 0.5418 s to 0.5842 versus 0.5055 s. Neither additional variant was retained. Reusing the whole grid cost 8 ms on the short byte signal but saved 40 ms on the short word signal. These are cumulative measurements, with scheduling noise, not isolated costs of individual functions.

## Limits and reproduction

The 3× target was met on the three full generated signals and the ordinary four-column prefix. Two prefixes missed the target. A single tile has one serial entropy stream, and the frame-parallel input benefits from FFmpeg's frame scheduling. This decoder parallelizes within the frame only. Other hosts, macOS and Windows were not measured. The user's exact benchmark input was unavailable.

Use `cargo run --release --example vp9_speed -- --bench input.ivf` for the native timer, or replace `--bench input.ivf` with `input.ivf output.yuv` for the planar bytes. Run `python3 .claude/skills/verify/check.py vp9-speed` for the generated tests.
