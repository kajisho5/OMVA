# Independent check of #236

- H.265 §7.4.2.2. Refuse one-byte HEVC NAL units and zero nuh_temporal_id_plus1 when converting configuration records or sample payloads to Annex B. Retain the single-byte AVC header rule.
- RFC 9639 §8.2, Table 3. Check the FLAC minimum and maximum block lengths, sample depth and nonzero audio clock before copying STREAMINFO to Ogg. Refuse to timestamp the stream on a different sample clock.

Both tests failed on the extracted prior checks. Both passed under cargo test --lib writers::. cargo clippy --lib and python3 .claude/skills/verify/check.py writers passed. Detected 9/9 isolated mutations affecting block minimum, order, bit depth, zero and inconsistent rate, temporal mask, short, forbidden and zero-length NAL units.

Seed 236, 1024 HEVC packet header mutations and 1024 FLAC STREAMINFO mutations. All 2048 returned the intended errors without a panic or timeout. Clean HEVC TS and FLAC Ogg controls decoded identically to the source via FFmpeg 9.1. A further 512 randomized mono/stereo PCM MOV inputs with 1–4097 frames, both endian orders, 16/24/32 bits and five sample rates were written and reopened with OMVA. FFmpeg recovered every source byte for AIFF (77), AIFC (96), AU (96), CAF (71), RF64 (78) and BW64 (94).

The writer owns no transaction. Its caller still has to discard the destination on error. These checks do not validate every codec payload, exhaustive edit handling, large file indexes, maximum sizes or all external readers. No program integration or changes to shared files.
