# VP9 encoder progress

## Stage 1 — frame headers, Boolean partitions and key frames

From codex/vp9-decoder at d6c2292. Source: [WebM VP9 Bitstream & Decoding Process Specification v0.7](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6, 7, 9 and 10. Scripted table extraction from the text. The conditions in §9.3.2 for partition table selection appear reversed. Use the fixed key-frame table for key frames as in the earlier conformance tests. The example writes IVF at 24 fps and accepts WIDTH HEIGHT DEPTH SAMPLING in.yuv out.ivf, where 1 through 4 mean 4:2:0, 4:2:2, 4:4:4 and 4:4:0. Assumes full-range BT.709.

Three Rust tests passed. OMVA and ffmpeg 9.1 returned the input bytes for 22 neutral 8-bit 4:2:0 pictures at 11 sizes (1x1 to 3840x2160), plus all 12 combinations of depth and sampling at 63x75. This stage rejects other sample values.

## Stage 2 — lossless residuals

Use the inverse of the lifting operations in §8.7.1.10, 4x4 DC prediction, the default scan, energy classes and context selection in §§6.4 and 9.3, category probabilities and sign bits. Tables were extracted from the text with a script. All wide samples are range checked. The lossless lifting and DC arithmetic coincide with those in the AV1 encoder.

Six unit tests passed. A scratch driver fed 48 streams to OMVA and ffmpeg 9.1, four geometries (1x1, 7x9, 63x75, 135x67), three depths (8, 10, 12) and four sampling formats (4:2:0, 4:2:2, 4:4:4, 4:4:0). All 192 zero, maximum, random and neutral pictures reproduced the raw bytes through each decoder.

## Stage 3 — redisplay and integration

Batches of one to four raw pictures begin with a key frame. When the entire next picture is identical, §6.2 and §8.9 allow a header selecting reference slot zero. Every other picture is a key frame. The test changes the very last source byte to check the exact-match condition. The example uses this batch API.

Eight Rust unit tests passed. The integration test logic against standalone binaries matched 288 pictures through each decoder. It includes repeated maximum and random pictures in all twelve formats.

## Stage 4 — hostile input and fault tests

An overflow-checked Rust driver tried 20,000 seeded mutations on batches formed by repeating a mutated buffer twice. Changes included flips, swaps, omitted and duplicated ranges, invalid depths and sampling codes, huge dimensions and missing final samples. Actual source dimensions before mutation were bounded by 67x67. 3,067 calls returned output and 16,933 returned errors, with no panic or ten-second timeout. Slowest call 47.92 ms. Peak child RSS 8,320 KiB.

Tested 24 individual faults in scratch copies. Each was detected by a Rust test or an OMVA byte comparison from the integration test.

## Stage 5 — speed and matched-quality comparison

Four testsrc2 pictures per case, 4:2:0 at 24 fps. Median seconds of three file-to-file runs per variant on a shared four-core host. Rust variants were interleaved, as were ffmpeg 9.1 libvpx-vp9 -lossless 1 with -threads 1 and with the default thread setting. The ffmpeg settings gave equal sizes. Both decoders reproduced the raw samples of each Rust variant and ffmpeg reproduced the raw samples from libvpx. The four Rust variants wrote identical IVF bytes.

|Case|Serial|Flat DC only|Threads only|Both|ffmpeg single|ffmpeg default|Rust bytes|ffmpeg bytes|
|---|---:|---:|---:|---:|---:|---:|---:|---:|
|1080p 8|0.3503|0.4577|0.2915|0.1808|3.9043|2.1955|720137|445229|
|1080p 10|0.6551|0.6188|0.4350|0.2869|7.4088|3.0474|1075585|593113|
|2160p 8|1.7933|1.6185|0.7477|0.7152|12.5812|8.2032|2556616|1702950|
|2160p 10|1.5953|1.3762|0.7874|0.8155|20.3078|13.5892|3849368|2280756|

Retained both flat-block transform shortcuts and up to four independent scoped workers. Sums of medians 4.3940 → 4.0712 → 1.9984 s, 7.3% and 50.9% reductions. Flat DC alone regressed at 1080p 8-bit and the combination lost slightly to threads alone at 2160p 10-bit. The final encoder was faster here but used 50–81.3% more bytes than libvpx. General inter prediction is absent. Timing is sensitive to other jobs and these are short synthetic clips.

All eight Rust tests and 288 dual-decoder comparisons passed again. The repeated hostile run returned 3,067 outputs and 16,933 errors with a 63.57 ms maximum, 8,320 KiB peak child RSS, no panics or timeouts. Both cargo clippy checks passed.

## Final verification

cargo test passed 661 tests. cargo test --example vp9_encode completed without separate example unit cases. cargo clippy and cargo clippy --example vp9_encode were clean. python3 .claude/skills/verify/check.py vp9_encoder passed the pinned component in 21.4 seconds.

## Lossy extension 1 — quantization, prediction and control

From VP9 v0.7 §§6–10, support qindices 1–255 for 8/10-bit 4:2:0. Estimate syntax and level cost against reconstructed squared error, comparing 16×16 and 8×8 units, DC/vertical/horizontal intra, and zero or new motion. Use 4/8-point DCT and directional 8-point ADST, quarter-pixel search, regular interpolation, LAST and GOLDEN, hidden future ALTREF with single or compound prediction, and loop filtering on all planes. Reordered pairs use a superframe and redisplay. The optional example arguments are `--qp INDEX` or `--bitrate BPS FPS`. The latter uses bounded rate feedback after each displayed frame or pair.

29 module tests passed. Checked 65,280 transform cases, 29,376 sample predictions and 2,000 searches. Reconstructed samples agreed with OMVA and ffmpeg 9.1 for all 784 pictures in 56 six-frame testsrc and 56 eight-frame testsrc2 streams, qindices 1/70/140/230 and sizes 8×8 to 320×180 including odd dimensions. Initially the first bidirectional picture at 32×32 disagreed with ffmpeg at x=16, y=0. Past independence clears the sign biases (§7.2), so use frame-parallel context reads without reset for this picture. The corrected stream matched both decoders and libvpx. Included this size in integration tests.

## Lossy extension 2 — rate, safety and speed

At 25 fps on 260 testsrc2 pictures of 130×98, the 70/140 kbit/s targets yielded 70.700/140.747 at 8 bits and 70.800/140.856 at 10 bits, excluding IVF framing. Both decoders agreed over all 1,040 pictures.

Bypass identity filtering, remove clipping of in-bounds tap addresses and stop trials at zero distortion or the minimum cost of signaling a residual. Repeated the 784-picture reconstruction check. Each large Rust stream stayed byte-identical and both decoders agreed on every sample.

Three testsrc2 frames, qindex 130, alternating Rust builds pinned to one core. Median wall seconds of three runs with CPU seconds in parentheses. Compared separately with ffmpeg 9.1 libvpx-vp9 defaults and -threads 1, at different quality. Shared host load varied.

|Size and depth|Before|After|ffmpeg default|ffmpeg single|
|---|---:|---:|---:|---:|
|1080p 8|2.7040 (1.7962)|1.0827 (0.7334)|0.7065|1.3915|
|1080p 10|3.8854 (1.7141)|1.1797 (0.8721)|1.2613|1.6345|
|2160p 8|11.3994 (6.0535)|4.0988 (2.7076)|2.5459|4.2201|
|2160p 10|10.0826 (7.3755)|4.2492 (3.3565)|5.7699|14.6278|

Sum of wall medians fell 62.2%, CPU medians 54.7%.

## VP9 lossy hostile inputs and fault injection

Standalone Rust 2021 scratch builds used overflow checks. The hostile driver used optimization level 3, a fixed seed of `0x735189ada3` and 20,000 cases. Each case attempted to construct a fresh lossy encoder and encode a batch from three 4:2:0 pictures. The source buffers used dimensions from 1 to 65 before mutation. Changes included byte flips, sample swaps, insertions, duplication, deletions, truncation, missing chroma, empty input, out-of-range 10-bit values, and invalid or extreme widths, heights, depths, quantizers, bitrates and frame rates. One set paired a 4096×2304 claim with a small buffer. The driver checked each expected success or rejection, output count and nonempty IVF frame payloads, or error code and message.

- 4,000 encoded (2,009 QP, 1,991 bitrate), 16,000 rejected. The maximum was 52.440577 ms in case 8,403. Timing covers encoder construction and the attempted batch, excluding test data generation. The per-case threshold was 10 s.
- Child peak RSS 8,448 KiB (Linux RUSAGE_CHILDREN). No panic, timeout or unexpected result.
- In a separate run the first 100 accepted cases (46 at 8 bits and 54 at 10 bits, 49 QP and 51 bitrate) were decoded with OMVA and ffmpeg 9.1. All 300 pictures matched the encoder's reconstructed visible samples in display order in both decoders. The remaining 3,900 accepted batches were checked for byte equality without decoding.
- In a separate run the driver saved lengths and contents for all 12,000 nonempty IVF frame payloads from 4,000 accepted batches. All were byte-identical before and after optimization.

The unmodified encoder passed all 29 standalone tests. The tests detected 34 of 34 planted faults. Each fault was compiled separately from a clean copy.

## VP9 matched quality

10 clips at 256×144, 16 frames each. libvpx-vp9 used its default CRF of 32. Rust IVF signals 24 fps and FFmpeg 25 fps. Metrics pair raw frames by display index. Re-encoding all ten references at 24 fps changed only the IVF rate field. Both decoders agreed on every sample in 101 Rust and 10 reference streams.
The optimized build reproduced all 38 matched endpoints byte for byte on 3 runs each.

| Metric | libvpx-vp9 bytes | Rust bytes | Size ratio | libvpx-vp9 s | Baseline s | Optimized s | Time ratio |
|---|---:|---:|---:|---:|---:|---:|---:|
| PSNR | 304,272 | 492,550 | 1.62× | 5.5255 | 21.0126 | 12.4990 | 2.26× |
| SSIM | 304,272 | 522,726 | 1.72× | 5.5255 | 23.4250 | 13.6044 | 2.46× |

| Clip | PSNR qindex | Size | Time | SSIM qindex | Size | Time |
|---|---:|---:|---:|---:|---:|---:|
| motion-8 | 46–47 | 2.30× | 6.93× | 41–42 | 2.46× | 5.31× |
| quiet-8 | 28–29 | 2.30× | 9.44× | 32–33 | 2.15× | 10.36× |
| grain-8 | 79–80 | 1.48× | 1.45× | 77–78 | 1.58× | 1.40× |
| cuts-8 | 66–67 | 1.57× | 4.91× | 63–64 | 1.62× | 8.31× |
| screen-8 | 28–29 | 2.18× | 4.43× | 22–23 | 2.37× | 5.31× |
| motion-10 | 52–53 | 2.34× | 3.65× | 47–48 | 2.46× | 4.03× |
| quiet-10 | 38–39 | 2.20× | 4.34× | 39–40 | 2.13× | 4.36× |
| grain-10 | 81–82 | 1.49× | 0.82× | 79–80 | 1.58× | 0.94× |
| cuts-10 | 69–70 | 1.57× | 3.63× | 68–69 | 1.61× | 3.73× |
| screen-10 | 36–37 | 2.19× | 1.77× | 29–30 | 2.42× | 1.79× |

Ratios divide Rust by libvpx-vp9. Estimates interpolate between adjacent qindices separately for PSNR average and SSIM All. Timings include startup and I/O on a shared machine. libvpx-vp9 and optimized settings use medians of 3 runs. Baseline times use one run per setting. Timing comparisons are approximate because the load varied during compilation and concurrent encoder runs.

No size comparison reached 1.3×. The largest differences were on motion, text and quiet scenes. Likely contributors are the short search, a limited set of predictor combinations and directional modes, the 16×16 partition and 8×8 transform ceilings, fixed probabilities and signaling the same small-block syntax even across smooth areas. Hard cuts lack adaptive key frames. Noise is expensive for both encoders. The time comparison includes serial trials and full reconstruction of several candidate modes. These effects were not measured separately.

cargo test passed 682 tests, cargo test --example vp9_encode completed with no separate tests. cargo clippy and cargo clippy --example vp9_encode were clean. python3 .claude/skills/verify/check.py vp9_encoder passed in 12.4 seconds with the lossless and quantized dual-decoder tests.

## Next

Keep this draft open. The measured size gap and remaining tool limits are recorded above.
