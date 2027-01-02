# Independent check of #167

**196 / 196 byte-identical outputs, 13,746,999,712 bytes per build. No refusals or differences.** Used all 147 HEVC_v1 and 49 RExt archives from the [ITU exchange](https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/). Checked archive sizes against both indexes and reconciled the results against all 196 distinct .bin and .bit members.

Built cargo build --release --example hevc_decode at 1c541e5 (immediately before the speed changes) and f8546ff. The HEVC source difference from 1c541e5 to main 9e4a9e8 is the is_interlaced field initialized to false, outside the planar output. For each member, checked both exit codes, then used cmp on the complete display-order planar files. For the first 53 in archive name order, separately tried --check on the optimized decoder. 31 verified and 22 had no decoded picture hash at picture 0. This extra hash-only mode was not run on the other 143. The before/after comparison does not require a hash.

- Added a mixed-frequency check against full direct matrix multiplication using wide sums under H.265 §8.6. All four block sizes, both mirror signs, DC, rounding after combination and clipping. No production changes.
- cargo test --lib hevc:: passed 31/31. cargo clippy --lib passed. Detected 7/7 isolated mutations in DC scaling, rounding, parity, both mirror signs, upper clipping and frequency stride.
- Ran the hevc-speed Python suite with the release example and pinned FFmpeg 9.1. Passed all six 8/10/12-bit lossless ramp and moving-pattern cases, including cropping, hashes and truncation handling.
- Seed 167, 2048 bit flips of a three-picture 96 × 80 x265 stream with embedded hashes, also truncated every other case. Both builds rejected 1451 without publishing output and produced identical bytes for the other 597. No panic or timeout.

No full workspace, cross-platform or performance run. The result measures equivalence for these two official sets. It cannot detect defects common to both builds.

## Extension sets and superseded inputs

Also ran both unchanged examples on all 121 additional current streams in the exchange and the four archived SHVC/replaced streams. Checked the file sizes, one coded stream per archive, exit codes, full diagnostics for errors and absence of output on failure.

| Set | Same bytes | Same refusal |
| --- | ---: | ---: |
| 3D-HEVC | 0 | 27 |
| MV-HEVC | 0 | 9 |
| SCC | 0 | 15 |
| SHVC | 1 | 69 |
| SHVC/replaced | 0 | 4 |

SLLEV_A_VIDYO_1 produced 2,764,800 bytes matching the archive's layer 0 digest. No enhancement-layer comparison. The 120 current refusals were SPS extension (50), PPS extension (63), DPB exceeds level (3), external base layer (2), NAL header (1) and Exp-Golomb limit (1). All four superseded cases also hit the PPS extension check. These are the decoder's first diagnostics and do not imply the streams are invalid.

Across all six current sets, 197/317 outputs matched byte for byte (13,749,764,512 bytes), 120/317 had matching refusals. Zero observed changes in output, status or refusal diagnostics.
