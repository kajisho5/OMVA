# Pixel filters

Implemented native-grid filters and full-range 709 color operations on borrowed
planes. split and join validate grid sizes. Pixel expressions are Rust closures.
Color operations resample chroma by box averaging. The palette keeps populated
5-bit RGB cells in frequency order. Automatic correction stretches each plane.
Seeded noise is deterministic. The maximum plane length is 32 Mi samples.

Linux python3 tests/filter-pixels/run_tests.py passed odd dimensions at every
depth, primary colors, impulses and invalid inputs. Removing kernel reversal,
breaking hue wrapping or reversing exposure each failed its own assertion.
No CLI, expression parser, limited-range conversion or cross-OS verification.
