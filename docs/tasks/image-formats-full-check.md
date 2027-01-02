# Independent check of #238

Netpbm [PAM](https://netpbm.sourceforge.net/doc/pam.html) header and tuple definitions, [PBM](https://netpbm.sourceforge.net/doc/pbm.html) plain format and [PGM](https://netpbm.sourceforge.net/doc/pgm.html) / [PPM](https://netpbm.sourceforge.net/doc/ppm.html) raw raster separators.

- Read PAM headers by line through the newline after ENDHDR. Require exactly one width, height, depth and maxval. Distinguish zero from absence. Multiple TUPLTYPE values form a custom tuple, so refuse it instead of interpreting only the last one. Enforce MAXVAL 1 for black and white.
- Consume plain PBM digits individually. Consume exactly one separator before raw data so LF after CR can be a pixel. A nonstandard CRLF separator with extra data is rejected. PFM and RGBE keep their existing token handling.
- All three new cases failed before the change. The isolated rustc module and math tests passed 17/17. Detected 7/7 injected faults in raw separation, comments, repeated tuples, repeated dimensions, MAXVAL, polarity and first-sample handling.

Ran the repository image-formats-full Python harness with the isolated release example (overflow checks on) and pinned FFmpeg 9.1. Passed 218 round trips, 30 native ramps, 198 FFmpeg and 392 ImageMagick input layouts, compressed blocks and icon passes. 1572/2560 ordinary and 1769/2304 compressed modifications were rejected. A mutation can leave a valid image.

Eight QOI test images matched the supplied PNGs. Seed 142, another 512 random 8-bit QOI, TIFF, PPM, PAM and BMP images matched known input bytes. Both FFmpeg and ImageMagick recovered the encoded pixels. All 2048 truncations and signature errors were rejected without crash or timeout. No exhaustive coverage of other formats, high-depth combinations, custom PAM tuples or maximum dimensions. No full workspace Cargo run for this check.
