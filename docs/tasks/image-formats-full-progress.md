# Raster interchange

Merged `codex/check-image-formats` and `codex/check-image-formats-2` on main 11a5886. Extended `image_formats::{read,write}` and added `write_with(Format,&Image,Options)`. Pixels are top-first straight RGBA f32, with integer samples normalized to unit range. No program connections, color management or metadata round trip. The two original example APIs remain available.

## Coverage

- BMP core and Windows headers, palettes, RLE4/8, RGB masks and alpha. TGA indexed, monochrome and truecolor, raw and RLE, any origin. ICO selects the largest image, then the deepest. DIB with AND mask or embedded PNG with filters, transparency, CRC and Adam7 decoding.
- Classic TIFF strips and tiles, chunky or planar, palette, alpha, orientation, YCbCr input, 1/2/4/8/10/12/16-bit unsigned and 32-bit float or unsigned, horizontal and floating predictors on read, LZW, DEFLATE, PackBits, CCITT 1D, Group 3 and Group 4.
- PBM through PAM, PFM, QOI, RGBE flat and both RLE layouts with all eight coordinate orders. Single-element unsigned DPX gray/RGB/RGBA/ABGR, both byte orders, 8/10/12/16/32 bits. Verified ImageMagick's nonstandard packed RGBA12 and advisory file length using known pixel patterns.
- OpenEXR HALF/FLOAT/UINT, RGB or Y with optional alpha, scanlines and single-level tiles. Uncompressed, RLE, ZIPS, ZIP and PIZ. The paper describes the PIZ transforms. Controlled repeated, sparse and ramp signals with the official OpenEXR 3.5.5 binary established the missing packing details.
- DDS base raster with mask formats, DX10 and BC1/2/3. PCX palettes and RGB, SGI raw and RLE, PSD merged grayscale/indexed/RGB with alpha, PackBits, raw and ZIP (one stream or per channel). JPEG-LS gray and RGB, 2–16 bits, NEAR and planar output. X10/X11 bitmaps and XPM with variable keys, transparency and up to four hex digits per channel.
- An example exchanges two little-endian u32 dimensions followed by interleaved little-endian RGBA floats. Options include bits, compression, tile size, palette, uint, planar and NEAR. DDS bits=16 selects packed 16-bit pixels, with uint it selects RGBA16 UNORM. EXR bits=8 defaults to HALF.

## Verification

On Linux, `cargo test` passed 781 tests. `cargo test --examples`, `cargo clippy` and `cargo clippy --examples` passed. `python3 .claude/skills/verify/check.py image-formats-full` passed 1/1 with the pinned binaries.

- 218 exact self round trips, 30 native-depth ramp tests, 10 PNG icon cases, and independent DXT1/3/5 checks in both tools. Both original image test suites also passed. 198 FFmpeg-generated files and 392 ImageMagick settings passed the checks below.
- 4,864 damaged inputs (2,560 baseline and 2,304 compressed) including truncations and bit flips, 3,341 rejected. The others produced dimensionally valid images. No panic or hang.

- The generated tests enumerate native pixel formats from the pinned FFmpeg 9.1 encoders and vary compression, RLE, prediction, EXR precision and ICO payload. Expected pixels come from the original sample codes, the TIFF YCbCr matrix or JPEG-LS NEAR. Lossless native comparisons use binary32 equality, YCbCr uses less than 1e-7.
- ImageMagick 7.1.1-43 Q16 comparisons exercise depth, endian, palette, compression and tile combinations. Q16 to Q8 scaling and DXT interpolation can differ by one 8-bit unit. The 10-bit single-channel DPX check reads the declared words independently because this ImageMagick build reverses some triples. SGI mono16 is checked against source pixels, one-bit PCX against the explicit palette as decoded by FFmpeg. Separate two-way tests with OpenEXR 3.5.5 passed 165 cases, including clipped tiles and a wide PIZ alphabet.
- Six isolated source mutations all failed the tests. These shifted a DPX field, swapped BMP masks, doubled the RGBE scale, shortened TGA runs, added one to unfiltered icon bytes and changed the DEFLATE bit accumulator.

## Boundaries

Linux only. Windows and macOS byte identity remains unverified. Tests cover generated combinations, not every possible option value or vendor extension. Some external decoders differ on tiled TIFF, SGI mono16, packed DPX, one-bit PCX, DDS alpha and high-precision XPM. ImageMagick here lists no EXR or JPEG-LS coder. FFmpeg cannot decode every high-depth JPEG-LS RGB or TIFF layout. Normalized f32 cannot preserve every low bit of a UINT32. DXT, RGBE and reduced depths quantize. XPM None has binary opacity and no hidden color.

The API is for one bounded raster (up to 16 Mi pixels), not documents, animations or texture collections. It does not reconstruct PSD layers, BigTIFF, multipart/deep EXR, texture arrays, profiles or arbitrary X server color databases. Adobe lists PSD ZIP prediction without defining its transform in the available specification. Code 3 returns an explicit error. ZIP code 2 is implemented. Unknown layouts and unsupported compression return errors. No third-party implementation source used.

## References
- http://chriscox.org/TIFFTN3d1.pdf
- https://doi.org/10.3390/electronics15143019
- https://download.osgeo.org/libtiff/doc/TIFFphotoshop.pdf
- https://en.wikipedia.org/wiki/RGBE_image_format
- https://floyd.lbl.gov/radiance/refer/filefmts.pdf
- https://learn.microsoft.com/en-us/previous-versions/ms997538(v=msdn.10)
- https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapfileheader
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapv5header
- https://learn.microsoft.com/en-us/windows/win32/direct3d10/d3d10-graphics-programming-guide-resources-block-compression
- https://learn.microsoft.com/en-us/windows/win32/direct3d9/opaque-and-1-bit-alpha-textures
- https://learn.microsoft.com/en-us/windows/win32/direct3d9/textures-with-alpha-channels
- https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dds-header
- https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dds-header-dxt10
- https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dds-pixelformat
- https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dx-graphics-dds-pguide
- https://learn.microsoft.com/en-us/windows/win32/gdi/bitmap-compression
- https://moddingwiki.shikadi.net/wiki/PCX_Format
- https://netpbm.sourceforge.net/doc/pam.html
- https://netpbm.sourceforge.net/doc/pbm.html
- https://netpbm.sourceforge.net/doc/pfm.html
- https://netpbm.sourceforge.net/doc/pgm.html
- https://netpbm.sourceforge.net/doc/ppm.html
- https://openexr.com/en/latest/OpenEXRFileLayout.html
- https://openexr.com/en/latest/TechnicalIntroduction.html
- https://paulbourke.net/dataformats/pic/
- https://paulbourke.net/dataformats/sgirgb/sgiversion.html
- https://qoiformat.org/qoi-specification.pdf
- https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/
- https://www.fileformat.info/format/dpx/egff.htm
- https://www.fileformat.info/format/pcx/egff.htm
- https://www.fileformat.info/format/tga/egff.htm
- https://www.fileformat.info/format/xbm/egff.htm
- https://www.itu.int/itudoc/itu-t/com16/tiff-fx/docs/tiff6.pdf
- https://www.itu.int/rec/T-REC-T.4-200307-I/en
- https://www.itu.int/rec/T-REC-T.6-198811-I/en
- https://www.itu.int/rec/T-REC-T.87-199806-I/en
- https://www.rfc-editor.org/rfc/rfc1950.txt
- https://www.rfc-editor.org/rfc/rfc1951.txt
- https://www.w3.org/TR/png-3/
- https://www.x.org/docs/XPM/xpm.pdf
- https://www.x.org/releases/current/doc/libX11/libX11/libX11.html
