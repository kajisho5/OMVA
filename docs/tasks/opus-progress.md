# Opus progress

## Stage 1 — framing and range decoding

From main 60d1061. Sources: [RFC 6716](https://www.rfc-editor.org/rfc/rfc6716.html) §§3–6 and [RFC 8251](https://www.rfc-editor.org/rfc/rfc8251.html) test vector description. No reference implementation opened. The packet reader checks all four framing codes, size limits, 120 ms duration and extended padding. The range reader is test-only until symbol parsing is connected.

Verified all 36 SHA-1 checksums in RFC 8251 for the 12 bitstreams and 24 reference outputs. All 20,075 packets and 28,245 frames passed the framing checks. Four Rust tests passed. This is not a PCM comparison.

Source limitation: RFC 6716 §§1 and 6 make Appendix A implementation code authoritative. The prose in §4.3.2.1 delegates the CELT coarse-energy distribution parameters to e_prob_model without giving its values. Decoding that layer from these texts alone cannot currently be verified. Keep the source restriction and return explicit unsupported errors for unavailable tools.

## Next

Use the SILK tables printed in the RFC to check frame symbols against the final ranges.
