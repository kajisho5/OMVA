# Opus progress

## Stage 1 — framing and range decoding

From main 60d1061. Sources: [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716.html) §§3–6 and [RFC 8251](https://www.rfc-editor.org/rfc/rfc8251.html) test vector description. No reference implementation opened. The packet reader checks all four framing codes, size limits, 120 ms duration and extended padding. The range reader is test-only until symbol parsing is connected.

Verified all 36 SHA-1 checksums in RFC 8251 for the 12 bitstreams and 24 reference outputs. All 20,075 packets and 28,245 frames passed the framing checks. Four Rust tests passed. This is not a PCM comparison.

Source limitation: RFC 6716 §§1 and 6 make Appendix A implementation code authoritative. The prose in §4.3.2.1 delegates the CELT coarse-energy distribution parameters to e_prob_model without giving its values. Decoding that layer from these texts alone cannot currently be verified. Keep the source restriction and return explicit unsupported errors for unavailable tools.

## Stage 2 — SILK symbol decoding

Transcribed the RFC tables with a script and checked PDF sums, index domains and dimensions. Table 17 prints “g” between rows 5 and 7. Restoring that row at 6 fixes a shifted index and an out-of-bounds access. Six unit tests passed including this case and §4.1.2 zero extension. The bit usage estimate can exceed the packet size for SILK (up to nine bits here). It determines the presence of redundant CELT data, not a hard stop on reading the mandated implicit zero bits.

Parsed LBRR, mid/side, gain and spectral indices, pitch, shell splits and excitation. Final range agrees on 4,512/4,526 SILK-mode packets, including all of 02 (1,185), 03 (998) and 04 (1,265). In 08 and 09 it agrees on 4/5 each, in 12 on 1,056/1,068. The remaining 14 contain a redundant CELT frame. No PCM claim yet.

## Next

Reconstruct the signal and compare with both sets of official PCM files.
