# Test sources

Implemented gradients, Mandelbrot, cosine zone plates, consecutive RGB tiles,
eight vertical bars at two amplitudes, seeded noise, PCM expressions and
frequency-sampled FIR design. The chart uses 24 to 48 bit packed RGB codes.
Images and PCM buffers are limited to 2^24 pixels or samples per call.

Linux python3 tests/test-sources/run_tests.py passed. Incorrect bar amplitude,
escape comparison and inverse transform scaling each failed a separate test.
No broadcast sync or PLUGE pattern, program wiring or cross-OS verification.
