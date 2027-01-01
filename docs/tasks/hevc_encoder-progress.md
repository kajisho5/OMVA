# HEVC encoder

## Stage 1 — Annex B, parameter sets and PCM

- Branch from codex/hevc-decoder-speed at 076e496. The encoder is a separate Rust module. Source: [H.265 (01/2026)](https://www.itu.int/rec/T-REC-H.265-202601-I/en), §§7.3–4, 9.2, 9.3, Annexes A and B. Extracted Tables 9-52 and 9-53 from the recommendation. Arithmetic coding follows Figures 9-10 through 9-15.
- Added a checked planar input format, RBSP and emulation prevention, VPS, SPS, PPS, IDR slice, arithmetic decisions and PCM. Main 4:4:4 16 Intra profile, one picture per access unit. PCM establishes an uncompressed fallback. No compression claim at this stage.
- Six standalone unit tests passed. A scratch driver wrote deterministic 130×98 random planes with 4:0:0, 4:2:0, 4:2:2 and 4:4:4 sampling. The OMVA HEVC decoder matched all original bytes at 8, 9, 10, 12, 14 and 16 bits. ffmpeg 9.1 matched all 16 cases at 8, 9, 10 and 12 bits. It explicitly rejects the 14- and 16-bit depths in the SPS, so there is no independent confirmation for those eight cases.

## Stage 2 — lossless intra prediction and residual coding

- Added horizontal and vertical intra prediction with implicit residual DPCM, chroma including split 4:2:2 transforms, transform and quantization bypass, diagonal coefficient groups, adaptive Rice remainders, bypass bins, context rollback for PCM and post-encapsulation stuffing (§§7.3.8, 8.4, 9.3). Added the raw input example and a generated test script.
- Fixed an initial significance-context error. Table 9-4 assigns the shared intra contexts to entries 126 and 127 of Table 9-29. A new regression checks that pair. The 21 monochrome probes with noise, ramps, sparse changes, midpoint and other flat signals now match the original samples in both decoders. Repeated the Stage 1 random-plane comparisons with the same results.
- 12 standalone unit tests passed. cargo clippy --lib --example hevc_encode was clean. Running tests/hevc_encoder/run_tests.py with a standalone build of the example and the existing OMVA hevc_decode binary verified all 18 generated cases (54 pictures), including non-aligned sizes. Both decoders matched the raw inputs byte for byte. The five-picture 320×240 10-bit case encoded to 71,429 bytes.

## Next

Check hostile inputs, compare size and time with lossless x265, optimize and rerun the full tests.
