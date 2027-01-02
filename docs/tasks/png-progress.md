# png progress

## Stage 1 — PNG and animation

From RFC 1950, 1951, 2083 and W3C PNG Third Edition sections 4, 5, 8–11 and 13. Own zlib and Deflate reader and writer, 32 KiB history, stored, fixed and dynamic blocks. All five PNG filters and Adam7 reconstruction, all 15 colour and depth combinations, PLTE and tRNS. APNG preserves play count, rational delays and a separate poster. Supports both blends and all three disposal modes. Use png_encode RAW OUTPUT WIDTH HEIGHT 8|16 [FPS] and png_decode INPUT RAW with RGBA8 or RGBA16BE.

The focused run passed 19 tests. An independent zlib reader matched 2,202 compressed streams, and our reader matched 500 independently generated streams. A long-code truncation test initially left a valid one-bit code and now leaves an incomplete prefix. Integration checks passed 19 exact comparisons with ffmpeg 9.1, including eight Rust files decoded by both programs. ffmpeg cannot blend its own rgba64be APNG. All six frames in that case matched the uncompressed input. A generated poster and offset-frame test also checked disposal, transparency and sequence errors.

### PngSuite results

PNG Third Edition Annex E points to the PNG site. Ran every PNG in https://www.libpng.org/pub/png/pngsuite.html (156 files). 152 matched ffmpeg 9.1 byte for byte. The 4-bit grayscale tbbn1g04.png has tRNS value 7, so the 516 samples at 7 must have zero alpha. OMVA agrees with the key and ImageMagick, ffmpeg returned opaque. Rejected x00n0g01.png (zero dimensions), xcrn0g04.png and xlfn0g04.png (signature). The other host at www.schaik.com returned HTTP 503.

## Next

Finish robustness, timing and repository checks.
