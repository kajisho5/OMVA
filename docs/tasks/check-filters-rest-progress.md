# Cross-check of #271 at 2a9dfa6

Run python3 tests/check-filters-rest/run_tests.py /path/to/libomva.rlib with the optimized filter library. Checked the standalone API on Linux and the [filter descriptions](https://ffmpeg.org/ffmpeg-filters.html) for field order, interleaving, averaging, differences and accumulation.

* 432 layouts, depths 8 through 16, 4:2:0 / 4:2:2 / 4:4:4, odd sizes including width one. Frame-packed lines separated into the two source planes. Field packing matched the explicit even and odd row lists and reversed cleanly. Averaging a ramp and its reverse gave their constant midpoint.
* Audio from one through 64 channels. Integrating the derivative restored a quadratic sequence exactly. Trimming preserved samples and shifted a negative timestamp by the selected frame count.
* Rejected 2,048 each of short planes, timestamps outside signed 64-bit range and incomplete stereo blocks. Compared the field pattern with six faulty results, swapped fields, reversed rows, repeated row, truncation, changed bit and concatenation.
* This check covers these identities. No HDCD control stream or full option parity assessment. No shared code changed.
