# H.264 high bit depth and additional chroma formats

## Decoder

Based on main `e7df6cc`. The byte decoder retains its u8 planes and 4:2:0 macroblock layout. Both paths build the same picture, DPB, field and slice machinery. The new `h264::high::decode` accepts length-prefixed access units. `h264::high::decode_annex_b` sends cropped pictures to a callback in display order. Plane strides count samples. The example writes the coded planes in order, with a single plane for monochrome, bytes at depth eight and little-endian words above eight. No programs were connected.

The wider decoder handles signed QP, per-component scaling, 4:2:2 DC transforms, CAVLC and CABAC categories, intra reconstruction, inter prediction, weighted samples, deblocking, PCM and transform bypass including residual DPCM. Independent planes get separate reference states. The interleaved group map uses the same-group successor even across a gap and defers deblocking until reconstruction is complete.

Sources are [ITU-T H.264 (06/2026)](https://www.itu.int/rec/T-REC-H.264-202606-I/en), especially §§6–9 and Annexes A and B, [FRExt](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/FRExt/), [Professional profiles](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/Professional_profiles/) and [AVCv1](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/AVCv1/). Table 9-26 prints 641 between 540 and 542. The intervening row initializes context 541. The 4:2:2 DC calculation uses qPDC for normalization and exponent (§8.5.11.2).

## Acceptance checks

Scanned the 242 entries (244 streams) in the three ITU directories. Decoded all 64 applicable streams through the last picture, including the twelve high-depth interlaced streams rejected by the earlier decoder. No byte differences were observed in any available like-for-like comparison. The evidence varies by stream.

|Comparison|Count|Result|
|---|---:|---|
|Decoded images supplied in the ITU archive|12|All raw hashes matched. For the three monochrome files the comparison added the neutral chroma in the supplied YUV files.|
|Unmodified bitstreams decoded with FFmpeg 9.1|51|All matched, including the 12 above. The three monochrome luma planes were also compared directly.|
|Independent colour planes, Mitsubishi|10|FFmpeg rejects the original SPS. For comparison only, split each picture into three monochrome streams (§8.1). Selected each plane's scaling lists and used PPS ID 1 to replace the two omitted colour plane ID bits without shifting the entropy data. All 30 plane hashes matched over 296 frames.|
|Independent colour planes, Sejong|3|No raw reference found. FFmpeg rejects independent planes and these streams use FMO. All three lossless encodings, CAVLC intra, CABAC intra and CABAC predictive, produced the same 100 frames, SHA-256 `a23e356a61c41f0f621a2cd363adf374181c1c4058726cffa32dce61443ee6c9`. This is a cross-check, not an independently verified reference.|

## Independent checks

- Generated 34 PCM cases covering component order, crops, 8/10/12/14-bit samples, independent planes and group traversal. All matched the constructed sample values.
- Generated 16 lossless signals and 16 inter-picture streams across monochrome, 4:2:0, 4:2:2, 4:4:4, CAVLC and CABAC. Every lossless output matched the source. All 32 matched the pinned FFmpeg 9.1 comparison.
- Rejected 2,048 distinct truncations of the independent-plane bitstream with structured errors. Another 2,048 bit mutations across progressive and MBAFF 10-bit 4:2:2 and 4:4:4 produced 1,448 errors and 600 decodes, without panic or timeout. A changed bit can still form a valid stream.
- Nine independently compiled faulty copies failed the generated checks. The changes removed the left crop, swapped word endianness, halved 4:2:2 chroma height, disabled bypass, changed the luma QP offset, halved the default DC predictor, changed 4×4 normalization, omitted deblocking threshold scaling and exchanged CABAC category initializers. No faulty copy is included.

- In scratch, the length-prefixed and Annex B APIs agreed on sample values, strides, bit depth and picture order for 12 synthetic 10-bit streams and all three Sejong streams. The length-prefixed input used the display sequence indices from the first pass as its timestamps.
- Another 144 generated streams covered weighted prediction, B frames, clipping, field order, macroblock-adaptive frame/field coding and transform bypass. 134 decoded and were byte-identical to FFmpeg. Ten CABAC lossless streams had a nonzero `pcm_alignment_zero_bit` after DecodeTerminate (§§7.3.5, 7.4.5 and 9.3.3.2.4). All ten failed with that reason. Changing only the 30 bad padding bits in scratch copies made all ten outputs match the original source samples and FFmpeg. For example, at RBSP bit 38 of the first progressive 10-bit 4:2:0 case, terminate returned one at range 286 and offset 287. The remaining two bits were 01 instead of 00. The decoder keeps the zero check.

## Regression and time

The byte path and main had identical outputs on all 73 previously supported ITU interlaced streams. Each also matched the supplied reference hashes. Speed measurements used one CPU, a generated 1920×1080 60-frame testsrc2 sequence (30 fps, libx264 fast, GOP 30, two encoding threads), and the same Rust driver and compiler on both revisions.

With `rustc -C opt-level=3 -C lto=fat -C codegen-units=1 -C overflow-checks=yes`, one warmup and 15 alternating pairs, each invocation decoded the complete sequence twice into a black-box sink. Median process CPU seconds per complete decode are below.

|Conditions|Main|This branch|
|---|---:|---:|
|Core 2, concurrent builds and tests|0.886172|0.858785|
|Core 4, concurrent examples|0.736076|0.753271|
|Core 4, other work paused|0.667433|0.656985|

The isolated run showed no slowdown. Small differences under contention changed sign. An earlier nine-pair non-LTO smoke test including a raw file write gave median user CPU times of 0.75702 and 0.78424 seconds. Both raw files had SHA-256 `41f54c5bc93c19e1ab8fc2f364a120cd2b6377f77b39a48881e04a5c7201a383`. These measurements cannot guarantee the same timing on other hardware or material.

## Commands

- `cargo test` passed 1021 tests, including 127 H.264 tests. The extra `cargo test --examples` run was still executing the unrelated large PCM reader test when this report was written. Both reader tests passed separately with `cargo test --release --example readers`.
- `cargo clippy` and `cargo clippy --examples` completed without warnings.
- `python3 .claude/skills/verify/check.py h264-high` passed with the cached pinned FFmpeg n9.1-7-gb19b76de55-20261130. `cargo build --release --example h264_high_decode` builds the raw-output example. Repository checks used 16 release code generation units and LTO off, with overflow checks enabled. The timing run below the regression heading used separate compiler settings.

## Scope and limitations

The independent-plane Sejong files use three interleaved slice groups even though Annex A constrains the profiles. The decoder implements progressive, independent-plane map type 0 per §8.2.2.1. Other FMO modes remain unsupported. Decoding starts at an IDR picture. Switching between independent and joint planes in one request is unsupported. The high path caps frame size at 139,264 macroblocks and conservatively limits picture-buffer allocation to 1 GiB. It does not decode an auxiliary alpha NAL or connect to any program.

Tests ran on Linux. No macOS or Windows machine was tested. The raw writer specifies little-endian byte order explicitly. Matching a decoded output does not establish full conformance outside these cases. No official decoded reference was found for 52 streams and no independent decoder comparison was obtained for the three Sejong streams. The sample hashes below use the native output before adding any neutral chroma for comparisons.

## ITU stream results

|Archive entry|Format / depth|Frames|Comparison|OMVA SHA-256 prefix|
|---|---|---:|---|---|
|FREH10-1|4:2:0 / 10|360|FFmpeg|`8b6d64087166c252`|
|FREH10-2|4:2:0 / 10|358|FFmpeg|`aed1860eef247731`|
|FREXT1_TANDBERG_A|4:2:2 / 8|5|ITU raw and FFmpeg|`1e28d582481fcf0e`|
|FREXT2_TANDBERG_A|4:2:2 / 8|5|ITU raw and FFmpeg|`24dd079000a44ebd`|
|FREXT3_TANDBERG_A|4:2:2 / 8|5|ITU raw and FFmpeg|`7de0df0c56f0e38f`|
|HPCAMOLQ_BRCM_B|mono / 8|100|ITU raw and FFmpeg (neutral chroma added)|`a01286c86f1c8907`|
|HPCVMOLQ_BRCM_B|mono / 8|100|ITU raw and FFmpeg (neutral chroma added)|`c99aa7644e03cc02`|
|Hi422FR10_SONY_A|4:2:2 / 8|5|ITU raw and FFmpeg|`fef0e7fe9ac5909d`|
|Hi422FR11_SONY_A|4:2:2 / 8|5|ITU raw and FFmpeg|`2f829ad98f232dab`|
|Hi422FR12_SONY_A|4:2:2 / 8|5|ITU raw and FFmpeg|`a31c6a70cc0d5393`|
|Hi422FR13_SONY_A|4:2:2 / 10|5|ITU raw and FFmpeg|`2515ef2c7483385c`|
|Hi422FR14_SONY_A|4:2:2 / 10|5|ITU raw and FFmpeg|`6378f418dfc2e48f`|
|Hi422FR15_SONY_A|4:2:2 / 10|5|ITU raw and FFmpeg|`329163910e70d774`|
|Hi422FR1_SONY_A|4:2:2 / 8|5|FFmpeg|`500fc31e0ea16214`|
|Hi422FR2_SONY_A|4:2:2 / 8|5|FFmpeg|`1b89ead3499ef4a8`|
|Hi422FR3_SONY_A|4:2:2 / 8|5|FFmpeg|`c9b5ca0940f287ee`|
|Hi422FR4_SONY_A|4:2:2 / 8|5|FFmpeg|`60d893d0501cd297`|
|Hi422FR6_SONY_A|4:2:2 / 10|5|FFmpeg|`87ec579156dae410`|
|Hi422FR7_SONY_A|4:2:2 / 10|5|FFmpeg|`dbe4c895d6d6e522`|
|Hi422FR8_SONY_A|4:2:2 / 10|5|FFmpeg|`5eda0aa1ef1f5421`|
|Hi422FR9_SONY_A|4:2:2 / 10|5|FFmpeg|`95108e85b6c89065`|
|Hi422FREXT16_SONY_A|4:2:2 / 10|5|FFmpeg|`0ba8351c67ce62c2`|
|Hi422FREXT17_SONY_A|4:2:2 / 10|5|FFmpeg|`7bcaf29281cfb5f1`|
|Hi422FREXT18_SONY_A|4:2:2 / 10|103|FFmpeg|`5637e960f549a69f`|
|Hi422FREXT19_SONY_A|4:2:2 / 10|103|FFmpeg|`cfce11f9a1fdc716`|
|PPCV444I1_2008|4:4:4 / 14|120|FFmpeg|`97119c89a5712e12`|
|PPCV444I2_2008|4:4:4 / 14|120|FFmpeg|`984ffa05f2e4b632`|
|PPCV444I3_2008|4:4:4 / 14|120|FFmpeg|`e62450570af95207`|
|PPCV444I4_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`766c6498e3ee8caa`|
|PPCV444I5_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`88895cc022861404`|
|PPCV444I6_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`766c6498e3ee8caa`|
|PPCV444I7_SejongUniv_A|4:4:4 / 14|100|Same lossless samples across three streams|`a23e356a61c41f0f`|
|PPH10I1_Panasonic_A|4:2:0 / 10|10|FFmpeg|`34390c1745a7e313`|
|PPH10I2_Panasonic_A|4:2:0 / 10|10|FFmpeg|`b209dde84998af38`|
|PPH10I3_Panasonic_A|4:2:0 / 10|10|FFmpeg|`aadabc77b2191ba6`|
|PPH10I4_Panasonic_A|4:2:0 / 10|10|FFmpeg|`a0286c579c5c2328`|
|PPH10I5_Panasonic_A|4:2:0 / 10|10|FFmpeg|`962a23c35cbbb81c`|
|PPH10I6_Panasonic_A|4:2:0 / 10|10|FFmpeg|`04a10d524a25e88c`|
|PPH10I7_Panasonic_A|4:2:0 / 10|10|FFmpeg|`12e98d1b4e097c15`|
|PPH422I1_Panasonic_A|4:2:2 / 10|10|FFmpeg|`10b00bf591e4217e`|
|PPH422I2_Panasonic_A|4:2:2 / 10|10|FFmpeg|`3ad5b2b4cc5caa62`|
|PPH422I3_Panasonic_A|4:2:2 / 10|10|FFmpeg|`fbdb7c80a9b3dc65`|
|PPH422I4_Panasonic_A|4:2:2 / 10|10|FFmpeg|`09df7ef9cce4257e`|
|PPH422I5_Panasonic_A|4:2:2 / 10|10|FFmpeg|`fa4e0afbdc91e31a`|
|PPH422I6_Panasonic_A|4:2:2 / 10|10|FFmpeg|`c390d108d55b8982`|
|PPH422I7_Panasonic_A|4:2:2 / 10|10|FFmpeg|`17053092e9ae13fe`|
|PPH444I1_2008|4:4:4 / 14|120|FFmpeg|`8abec8cdd0e3f2a1`|
|PPH444I2_2008|4:4:4 / 14|120|FFmpeg|`f309cb18a9ff3028`|
|PPH444I3_2008|4:4:4 / 14|120|FFmpeg|`4ed97ef138a3ac01`|
|PPH444I4_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`6d82a95359b1cc55`|
|PPH444I5_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`54aa5617614bb99f`|
|PPH444I6_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`6d82a95359b1cc55`|
|PPH444I7_SejongUniv_A|4:4:4 / 14|100|Same lossless samples across three streams|`a23e356a61c41f0f`|
|PPH444P10_SejongUniv_A|4:4:4 / 14|100|Same lossless samples across three streams|`a23e356a61c41f0f`|
|PPH444P1_2008|4:4:4 / 14|120|FFmpeg|`5ef453f8fe8301d5`|
|PPH444P2_2008|4:4:4 / 14|120|FFmpeg|`7d49c9e815eff0f1`|
|PPH444P3_2008|4:4:4 / 14|118|FFmpeg|`bc2339ffa5d888f2`|
|PPH444P4_2008|4:4:4 / 14|118|FFmpeg|`d271cfbf6e9856fa`|
|PPH444P5_2008|4:4:4 / 14|118|FFmpeg|`c431c220800dd978`|
|PPH444P6_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`2f1c147a3574f697`|
|PPH444P7_Mitsubishi_A|4:4:4 / 14|30|FFmpeg per plane|`b619fac0130968d3`|
|PPH444P8_Mitsubishi_A|4:4:4 / 14|28|FFmpeg per plane|`630812e019e41c47`|
|PPH444P9_Mitsubishi_A|4:4:4 / 14|28|FFmpeg per plane|`fb88578b713bedc4`|
|alphaconformanceG|mono / 8|43|ITU raw and FFmpeg (neutral chroma added)|`c9b1099d3f785245`|
