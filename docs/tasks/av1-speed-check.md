# Independent check of #172

Compared the release av1_decode examples from main 9e4a9e8 (the AV1 decoder and example match the merge base 11a5886) and fead21c. No decoder changes. Used all 244 streams with reference lists under av1-1-b in the [AOM test-data bucket](https://storage.googleapis.com/aom-test-data?prefix=av1-1-b). Used the 242 IVF streams directly and remuxed the two Matroska streams to IVF by stream copy. Two additional unlisted .orig backup objects had no reference lists and returned HTTP 403.

- 242 pairs produced identical output by direct cmp of **191,937,516 bytes**. Zero differences. All 242 ordered display-picture checksum lists matched the published values.
- Both builds rejected the same two inputs with the same error before publishing an output. av1-1-b8-22-svc-L2T1 and L2T2, temporal unit zero, OBU offsets 58157 and 58162 respectively. The FFmpeg trace_headers filter shows level index 1 and a second spatial layer using the 1280 × 720 dimensions without an override. AV1 Annex A permits only 278784 luma samples at level 2.1, below 921600. These are identical refusals, not byte comparisons of output pictures.
- Added a four-symbol bitwise comparison from §8.2 across 33 tile lengths. Check range, value and position through partial refills and the −14 padding limit. Detected 7/7 mutations in the initial queue, refill offset, bit complement, refill increment, budget boundary, minimum probability and initial read width.
- cargo test --lib av1:: passed 38/38. cargo clippy --lib passed. The av1-speed Python suite using the built example and pinned FFmpeg passed all seven generated cases, including lossless 8/10/12-bit input. 2013 of 2048 payload bit flips were rejected, without crash or timeout. Some payload changes remain decodable.

No full workspace, cross-platform or throughput run. The comparison covers these inputs and the planar example, not arbitrary bitstreams or application integration.
