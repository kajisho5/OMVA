# HEVC encoder

## Stage 1 — Annex B, parameter sets and PCM

- Branch from codex/hevc-decoder-speed at 076e496. The encoder is a separate Rust module. Source: [H.265 (01/2026)](https://www.itu.int/rec/T-REC-H.265-202601-I/en), §§7.3–4, 9.2, 9.3, Annexes A and B. Extracted Tables 9-52 and 9-53 from the recommendation. Arithmetic coding follows Figures 9-10 through 9-15.
- Added a checked planar input format, RBSP and emulation prevention, VPS, SPS, PPS, IDR slice, arithmetic decisions and PCM. Main 4:4:4 16 Intra profile, one picture per access unit. PCM establishes an uncompressed fallback. No compression claim at this stage.
- Six standalone unit tests passed. A scratch driver wrote deterministic 130×98 random planes with 4:0:0, 4:2:0, 4:2:2 and 4:4:4 sampling. The OMVA HEVC decoder matched all original bytes at 8, 9, 10, 12, 14 and 16 bits. ffmpeg 9.1 matched all 16 cases at 8, 9, 10 and 12 bits. It explicitly rejects the 14- and 16-bit depths in the SPS, so there is no independent confirmation for those eight cases.

## Next

Implement lossless prediction and residuals, add the example, run both decoders, test malformed input and measure size and speed at equal quality.
