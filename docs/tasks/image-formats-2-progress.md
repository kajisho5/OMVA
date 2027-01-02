# Raster interchange

Added paired readers and writers for 12 strict profiles. Canonical single-image
headers, RGB8 or grayscale, opaque ICO, uncompressed EXR UINT, FITS BITPIX 8,
two-digit XPM, monochrome XBM, lossless single-component JPEG-LS.

Linux cargo clippy and python3 tests/image-formats-2/run_tests.py passed.
JPEG-LS matched ITU-T T.87 H.1/H.2 exactly. Tests reject truncated fixtures.
Changing Sun magic survived a round trip until a known signature check was
added. Wrong PCX version and JPEG-LS context initialization are detected.
No general metadata preservation, arbitrary headers or cross-OS tests.
