# Image format review of #142

| Reference | Check | Gap |
| --- | --- | --- |
| QOI 1.0 QOI_OP_INDEX | Reject consecutive same-slot index codes, preserve following RUN | Writer still omits delta optimization |
| TIFF 6.0 FillOrder p.32 and field tables | Refuse unsupported reversed bits and require three SHORTs for RGB BitsPerSample and explicit SampleFormat | Single strip only, no compressed TIFF |
| Portable formats and BMP | Native-size RGB and alpha comparisons, row padding | No full tuple or metadata audit |
| Other formats | Existing fixture verification across eleven types | No extensive random DPX, TGA, HDR, PFM, PBM or PGM sweep |

The original accepted a prohibited repeated index and malformed component counts, and ignored FillOrder. Both new tests failed on the original. Four isolated image tests passed and the existing eleven-format fixture function passed against the isolated example with pinned FFmpeg. Twelve functional mutations were detected across index checks, run length, delta biases, terminator, TIFF counts, flags and size. An extra diagnostic-only wording change was intentionally not asserted.

All eight official qoi_test_images.zip QOI/PNG pairs matched in RGBA including transparent pixels. Other official suites not verified. Seed 142, 512 ImageMagick RGB/RGBA images across QOI, TIFF, PPM, PAM and BMP, including 1x1 and odd sizes. All 512 inputs exact, no rejection. Both ImageMagick and FFmpeg decoded all 512 writes correctly. An initial 16-to-8 conversion changed some PAM samples by one. Comparing the native 16-bit bytes confirmed that sample v was stored exactly as v times 257 for MAXVAL 65535. Three short prefixes and a signature change per input gave 2048 refusals with no success, panic or 10 s timeout.

Mixed run 48.42 s, peak child RSS 34820 KiB. For a 4096-square black QOI at the pixel cap, streaming RGB in the example reduced RSS from 312736 to 263572 KiB (3.29 to 1.24 s, single concurrent runs). Verified all 50331648 output bytes after the change.
