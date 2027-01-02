# image-formats: read and write eleven raster formats

## Implementation

Add normalized straight RGBA image buffers and readers and writers for BMP, TIFF, TGA, PBM, PGM, PPM, PAM, PFM, QOI, Radiance HDR and DPX. Handle plain and raw portable greymaps and pixmaps, partial bytes, row order, endian conversion, floating samples, QOI packet codes and per-row padding.

## Verification

Two isolated tests and generated examples passed. Checked odd dimensions, hand-computed P3, big-endian P5, QOI delta and RGBE vectors and all truncations of the small fixtures. For all eleven formats, both the Rust reader and ffmpeg n9.1 decoded written 5 by 3 primaries or black and white patterns to the expected RGB24 bytes. Reversing bitmap bit order and flipping BMP storage orientation failed odd_rows. Changing the QOI luma bias failed vectors.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

16 Mi pixel cap. BMP24, single-strip chunky RGB8 TIFF, uncompressed TGA truecolour, standard grey/RGB PAM tuples, bottom-first PFM, flat -Y +X RGBE and single-element packed RGB8 DPX. No palette, TIFF compression, compressed Radiance scanlines, TGA RLE or packed 10-bit DPX. QOI writes RGB/RGBA, index and run packets. No colour management or metadata round trip. Non-bilevel output is quantized per target. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapfileheader
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader
- https://www.itu.int/itudoc/itu-t/com16/tiff-fx/docs/tiff6.pdf
- https://qoiformat.org/qoi-specification.pdf
- https://paulbourke.net/dataformats/pic/
- https://www.fileformat.info/format/dpx/egff.htm
- https://netpbm.sourceforge.net/doc/pbm.html
- https://netpbm.sourceforge.net/doc/pgm.html
- https://netpbm.sourceforge.net/doc/ppm.html
- https://netpbm.sourceforge.net/doc/pam.html
- https://netpbm.sourceforge.net/doc/pfm.html
- https://www.fileformat.info/format/tga/egff.htm
- https://en.wikipedia.org/wiki/RGBE_image_format

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py image-formats passed (1/1) with the pinned ffmpeg toolchain.
