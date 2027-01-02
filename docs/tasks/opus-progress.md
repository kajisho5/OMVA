# Opus progress

## Stage 1 — framing and range decoding

From main 60d1061. Sources: [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716.html) §§3–6 and [RFC 8251](https://www.rfc-editor.org/rfc/rfc8251.html) test vector description. No reference implementation opened. The packet reader checks all four framing codes, size limits, 120 ms duration and extended padding. The range reader is test-only until symbol parsing is connected.

Verified all 36 SHA-1 checksums in RFC 8251 for the 12 bitstreams and 24 reference outputs. All 20,075 packets and 28,245 frames passed the framing checks. Four Rust tests passed. This is not a PCM comparison.

Source limitation: RFC 6716 §§1 and 6 make Appendix A implementation code authoritative. The prose in §4.3.2.1 delegates the CELT coarse-energy distribution parameters to e_prob_model without giving its values. Decoding that layer from these texts alone cannot currently be verified. Keep the source restriction and return explicit unsupported errors for unavailable tools.

## Stage 2 — SILK symbol decoding

Transcribed the RFC tables with a script and checked PDF sums, index domains and dimensions. Table 17 prints “g” between rows 5 and 7. Restoring that row at 6 fixes a shifted index and an out-of-bounds access. Six unit tests passed including this case and §4.1.2 zero extension. The bit usage estimate can exceed the packet size for SILK (up to nine bits here). It determines the presence of redundant CELT data, not a hard stop on reading the mandated implicit zero bits.

Parsed LBRR, mid/side, gain and spectral indices, pitch, shell splits and excitation. Final range agrees on 4,512/4,526 SILK-mode packets, including all of 02 (1,185), 03 (998) and 04 (1,265). In 08 and 09 it agrees on 4/5 each, in 12 on 1,056/1,068. The remaining 14 contain a redundant CELT frame. No PCM claim yet.

## Stage 3 — SILK PCM

Fixed-point NLSF conversion and stability checks, LTP rewhitening, LPC synthesis, stereo and a windowed sinc resampler at the Table 54 delays. The decoder accepts a packet atomically. The example checks the IETF final range and writes 48 kHz stereo s16le, duplicating mono. Eleven tests passed. Checked all 20,075 packets and both .dec alternatives. Partial rows measure only decoded packets, resetting after each unsupported packet, without time alignment or omission of quiet samples. The two references give the same results on those portions.

| Vector | Correct final range / packets | Stereo sample pairs compared | PCM SNR dB | Result |
|---|---:|---:|---:|---|
|01|0/2147|0|—|CELT or hybrid|
|02|1185/1185|1201440|16.93|NB|
|03|998/998|1015680|18.38|MB|
|04|1265/1265|1278240|19.27|WB|
|05|0/2037|0|—|CELT or hybrid|
|06|0/1876|0|—|CELT or hybrid|
|07|0/4186|0|—|CELT or hybrid|
|08|4/1247|3840|19.05|partial|
|09|4/1337|3840|26.23|partial|
|10|0/1912|0|—|CELT or hybrid|
|11|0/553|0|—|CELT or hybrid|
|12|1056/1332|1013760|15.55|partial|

The standalone example reproduced the measured output for 02–04. PCM differs from the references. §4.2.9 leaves resampling non-normative. Moving NB and MB by one output sample changes SNR to 18.37 and 20.41 dB. This does not account for all differences. No opus_compare binary available, so the §6.1 metric and conformance remain unverified. No concealment, hybrid or CELT synthesis.

## Stage 4 — encoding and cross-decoding

Mono 20 ms SILK at 8/12/16 kHz. Search all 32 first-stage spectral entries, use zero spectral residuals, select subframe gains, quantize in a local synthesis loop and encode the shell blocks with a range writer. No pitch search, FEC, VBR target or DTX. The encoder produces packets and final ranges. The decoder example also accepts length-prefixed packets without a range field via --packets. Ogg framing for tests follows RFC 3533 and RFC 7845.

14 unit tests passed. Decoded nine 1 s Rust outputs with both OMVA and ffmpeg 9.1 (libopus). Silence stayed within 2 counts. For a 432 Hz tone and a 160–1120 Hz sweep, pairwise SNR was 43.32/41.73, 37.11/31.72 and 47.70/45.44 dB at 8, 12 and 16 kHz respectively. Both decodes exceeded 20 dB against the original samples after the resampler delay. They are not bit-exact.

Reverse direction: ffmpeg 12 kb/s CBR SILK sweep, 51 packets each. MB 27.16 and WB 41.39 dB pass. NB fails at 5.49 dB. RMS difference rises from 34 counts at packet 9 to 22,594 at 23, falling to 97 by 48. Starting both decoders at packet 23 gives 14 counts there. Rounding output history and rewhitened samples separately to 16 bits did not fix this and was discarded. Rechecked §4.2.7.9 floating-point equations. Divergence accumulates through voiced prediction. Exact fixed-point synthesis rounding is not given in the text. The failing check remains active.

## Stage 5 — hostile input

20,000 changed, truncated, repeated and exchanged packets from all 12 vectors: 2,720 decoded, 17,280 errors, maximum 30.69 ms. 20,000 mutated PCM buffers: 10,000 encoded and decoded with matching final range, 10,000 length errors, maximum 23.53 ms. 8,448 KiB process peak RSS, no panic or timeout.

## Stage 6 — speed and size

Cached the encoder's fixed filter set and evaluated four predictions together with an early exit when accumulated squared error reaches the best score. Resampling accumulates all phases together with a separate mono path. The first resampler change (interleaved channels per tap) took 1.2902 s summed versus 1.2806 s and was discarded. Final bitstreams and PCM were byte identical to baseline on each timing input. All three full vector outputs also matched baseline. Repeated both hostile runs: same counts, maximum 21.467 and 26.566 ms, peak 8,192 KiB. All 26 planted faults detected after adding reflection boundary and single-factor polynomial tests for two initial escapes.

120 s 432 Hz mono tone, wall seconds including I/O, medians of three, shared host. ffmpeg 9.1 uses libopus, voip 48 kb/s for encoding, Ogg-wrapped Rust packets for decoding. The Rust example uses IETF framing. Decoding produces stereo at 48 kHz. The retained decoder was remeasured against baseline after the first experiment.

|kHz|Direction|Before|After|ffmpeg -threads 1|ffmpeg default|
|---:|---|---:|---:|---:|---:|
|8|encode|0.5364|0.2312|1.0771|0.9705|
|12|encode|0.8017|0.2865|1.3912|1.1772|
|16|encode|1.0576|0.5435|1.5026|1.4349|
|8|decode|0.3380|0.2850|0.6662|1.2431|
|12|decode|0.6198|0.3491|1.3891|1.1290|
|16|decode|0.7016|0.5241|0.8758|0.7699|

Summed reductions of 55.7% for encoding and 30.2% for decoding. This signal did not give comparable fidelity at 48 kb/s. For a quality comparison, used ten seconds of 581 Hz plus 1420 Hz at amplitudes 11000 and 3000. Measured sample SNR through ffmpeg 9.1 libopus at the original sample instants after delay compensation, counted only packet bytes, and timed three encodes per selected rate. ffmpeg libopus lowdelay can use CELT. SNR is a waveform metric only.

|kHz|Rust dB / bytes / s|ffmpeg dB / bytes / s|ffmpeg setting|
|---:|---:|---:|---|
|8|34.01 / 60454 / 0.0361|34.09 / 36945 / 0.2717|24640 b/s VBR|
|12|31.46 / 87560 / 0.0452|31.68 / 31062 / 0.1743|24765 b/s CBR, 6 kHz cutoff|
|16|45.91 / 115666 / 0.0826|43.07 / 180159 / 0.1562|127531 b/s VBR, unmatched|

Rust was faster here but 64% and 182% larger at the two close SNRs. At 16 kHz, ffmpeg remained at 43.07 dB even at 239546 b/s CBR. No matched-quality conclusion for that case.

## Repository checks

cargo test passed 673 tests. Both example targets built (no local tests). Rechecked the 14 Opus tests and clippy for the library and both examples after the resampler change, all clean. python3 .claude/skills/verify/check.py opus failed on the 8 kHz external sweep described above. All nine self-encoded signals and the other two external sweeps passed. This is partial SILK support, with a known interoperability failure.

## Correction — cumulative prediction error on the NB sweep

The unchanged integration check now passes in the standalone release build. Re-read §4.2.7.9 and used the reciprocal refinement in §4.2.7.5.8 to implement fixed-point gain changes and rewhitening. Keep LPC state in Q14 and residual history in Q15 relative to the gain. Truncation of individual products and gain ratios affects subsequent predictions. Added checks across every gain and every legal downward transition. All 15 isolated tests passed. No implementation source used.

The first floating-point result differed from the local libopus.so.0 output even on sample one at 8 kHz. With fixed-point history all 8,155 aligned samples agree before rate conversion. The same external ffmpeg 9.1 NB sweep now measures 42.18 dB, up from 5.49 dB. MB and WB measure 32.53 and 42.11 dB. All nine encoder cases passed. Rechecked all twelve official vectors and both PCM alternatives: same 4,512 matching final ranges, PCM SNR on supported parts of 02, 03, 04, 08, 09 and 12 respectively 16.94, 18.38, 19.28, 19.62, 26.82 and 15.55 dB. The non-normative resampler still differs. Repeated both sets of 20,000 mutations: unchanged counts, maxima 28.044 and 40.190 ms, peak RSS 8,448 KiB.

Retimed the stage 6 resampler with fixed-point synthesis on both sides. Same 120 s cases, three interleaved runs, byte-identical on every comparison. In order of 8, 12 and 16 kHz, median seconds before were 0.3808, 0.8033, 0.9465 and after 0.2911, 0.4806, 0.9635. Total down 18.6%, with a 1.8% slowdown on WB in this run. ffmpeg single thread 1.9355, 2.0033, 2.2067 and default 1.6144, 2.3041, 2.7284. Shared host under concurrent test load.

## Repository checks after fixed-point synthesis

`cargo test` passed 674 tests. Both example test targets built (no additional tests). `cargo clippy` and clippy on both examples were clean. `python3 .claude/skills/verify/check.py opus` now passes in 7.7 s with the same nine self-encoded checks and all three external sweeps, including the previously failing 8 kHz input. The SILK-only limitations in stage 1 still apply.

## CELT and hybrid continuation

Continued codex/opus from 6186dbb. Added reset-state CELT silence decoding, fractional range accounting, hybrid SILK parsing with the shared range state and redundancy bounds, band dimensions and caps, TF and intensity costs, and unsplit PVQ unranking. Numeric extraction from RFC 6716 Appendix A was restricted to the four tables named by §§4.3.1–4.3.3 (tf_select_table, e_prob_model, cache_caps50, LOG2_FRAC_TABLE). The names, provenance and archive license are in src/opus/celt/coefficients.rs. No other implementation text was inspected.

An isolated rustc --test run passed 18 Opus tests. Changing the pulse budget, cap bias and silence probability made codewords, budgets and silence fail respectively. Ran all 12 RFC 8251 .bit vectors through an optimized Rust packet harness with overflow checks and resets after unsupported packets. Summed matching final ranges rose from 4,512 to 4,572 of 20,075. No mismatched successful final ranges. This is not PCM conformance. All 15,549 hybrid or CELT packets reached the prefix parser, including 4,491 hybrid packets.

|Vector|Matching final ranges / packets|
|---|---:|
|1|0/2147|
|2|1185/1185|
|3|998/998|
|4|1265/1265|
|5|0/2037|
|6|0/1876|
|7|0/4186|
|8|15/1247|
|9|19/1337|
|10|34/1912|
|11|0/553|
|12|1056/1332|

**Incomplete.** The permitted tables do not specify the integer Laplace probability update delegated to ec_laplace_decode in §4.3.2.1, the permitted pulse subsets of §4.3.4.1 or the split gain quantizer of §4.3.4.4. I could not establish these details from the allowed sources. No guessed decoding or substitute PCM. Non-silent CELT, hybrid high-band synthesis, redundant audio and transitions return errors. The full official suite does not pass. No macOS or Windows checks. Repository builds use incremental and debug info off, release LTO off and 16 codegen units.

https://www.rfc-editor.org/rfc/rfc6716
https://www.rfc-editor.org/rfc/rfc8251

## Repository checks

On Linux, cargo test passed (677 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py opus passed (1/1) with the pinned ffmpeg toolchain.
