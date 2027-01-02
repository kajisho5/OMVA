# VP9 speed check of #269

Comparing e7df6cc and f4bd6ef directly in one process. The public word-plane method on the optimized side goes through decode_native. Compare per-packet picture count, every plane sample, coded and render sizes, depth, subsampling, colour, range, source index, random access and diagnostic code and text. The byte counts below use one byte per 8-bit sample and two above eight bits. No program changes.

## Progress

* [WebM test corpus](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/) with digest lists, 727 files. 606 ended normally. The other 121 produced the same diagnostic on the same packet with identical prefixes. 70 bitstream overruns, 40 nonzero Boolean padding errors, 7 dequantized coefficient limits, 3 transform precision limits and one short superframe index. Compared all 8,701 displayed pictures, 6,975,588,866 bytes. No differences. This tests equivalence, not agreement with the publisher's digests.
* 19 additional long streams with no digest lists. In progress. Four completed with 84,455 displayed pictures and 14,532,235,470 bytes matching. Fifteen pending. No prefix or extrapolated result counted as a completed stream.
* 39 separately marked invalid files, including four without VP9 in the filename. 38 had matching rejections, with 24 displayed pictures before failure. One invalid IVF (s45551) has a broken file header including the codec tag and was not decoded. The harness reads an original IVF from byte zero. Remuxing via FFmpeg 9.1 initially skipped the seven packets in the intra-only test, corrected with -copyinkf. Five invalid WebMs produced empty remuxes. Extracted their sole packets with ffprobe and compared those.
* Both rejected 2,048 corrupt key sync words. Six compiled changes to the optimized result were all detected: luma and Cr changes, Cb truncation, width, source index and random access. No differences in matched decoder outputs. No comparison after a refusal or on other operating systems.

## Reproduce on Linux

Use a fresh directory. ROOT is a checkout containing both commits. D=$ROOT/tests/check-vp9-speed. The scripts build the two Rust modules directly with shared type declarations from main. Compare each end packet count against the independent inventory. [Bitstream and decoding specification](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6–9.

```sh
sh "$D/build.sh" "$ROOT"
python3 "$D/download.py"
python3 "$D/packet_counts.py" > counts
python3 "$D/run_tests.py" > results
python3 "$D/faults.py"
```
