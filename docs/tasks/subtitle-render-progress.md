# Subtitle rendering

Implemented a top-left ASS run using an input coverage mask or one polygon.
Supports border, shadow, Gaussian blur, rotation about the anchor, scaling,
motion, simple fades, timed sweep, rectangular clip and inverse clip.
Linux cargo clippy and python3 tests/subtitle-render/run_tests.py passed.
Changing karaoke units, rotation sign and fade slope failed distinct tests.
No full ASS parser, shaped glyph rasterizer, spline paths, vector clipping,
off-canvas source padding, cross-OS or program integration.
