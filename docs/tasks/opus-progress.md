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

## Next

Measure the speed of both directions, compare output sizes and run repository checks.
