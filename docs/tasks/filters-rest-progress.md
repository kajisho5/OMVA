# Remaining filter operations

From main e7df6cc. Standalone module, no program wiring. Checked the 49 names with the pinned FFmpeg 9.1 help and consulted the public filter manual. These are callable operations on validated inputs, with explicit options and closures rather than a command-line expression interpreter. They do not implement every FFmpeg option.

## Coverage

* Plane samples use 8 to 16 bits. 4:2:0, 4:2:2 and 4:4:4 use rounded-up chroma dimensions. Coordinate-changing operations take a plane at a time. The caller supplies the appropriate coordinates on each plane.
* bitplanenoise uses local majority. colormap maps to a nearest patch. convolve and deconvolve use circular FFTs with a top-left origin, normalized impulse and optional regularization. fftfilt takes folded frequency weights. xcorrelate and find_rect use normalized dot products with no mean subtraction. mestimate is exhaustive SAD. dblur uses replicated edges, varblur uses an integral image. Implemented cover_rect overlay, removelogo filling, limitdiff, multiply, reversible shufflepixels and showpalette.
* field, fieldhint and phase use explicitly selected sources. repeatfields produces fields, il separates and restores them. framepack offers four spatial layouts. tinterlace implements merge, tblend average, tpad edge cloning. Implemented framestep, random cache permutations, shuffleframes, select, trim, rational setpts, thumbnail and segment. No metadata or file parsing for hints.
* readeia608 and readvitc require known bit intervals. Check parity or sync, checksum and time fields. No automatic scan or analog clock recovery.
* aderivative, aintegral, aeval, amultiply, apad, asetrate, aselect, atrim and ainterleave operate on blocks. acue returns delay to the scheduler. afireqsrc supports custom piecewise constant bands. apsyclip projects clipping errors through a spectral mask. spectrumsynth inverts one linear magnitude and phase column with a rectangular window. No FFmpeg preset emulation, logarithmic video unpacking or overlap synthesis.
* **HDCD remains unsupported.** The manual and public overview explain the functions but did not establish the control word encoding and peak expansion mapping. The function returns a reason, with no synthetic expansion.

## Checks

Eight isolated Rust test groups pass. They cover all named operations including the HDCD error, 27 depth and chroma combinations on 5 by 3 luma, and 2,048 iterations each of six invalid input families. Seven planted changes detected: integral sign, odd-field offset, reversed threshold, conjugated convolution, drop-frame bit, rounded-down chroma and source instead of target color. A constant FFmpeg float sample experiment exposed incorrect scale and offset order in multiply. A separate integer regression got 80 before the fix and 50 after it. No blanket claim of numerical agreement, Windows or macOS runs, or HDCD support.

* https://ffmpeg.org/ffmpeg-filters.html
* https://en.wikipedia.org/wiki/Chirp_Z-transform#Bluestein's_algorithm
* https://en.wikipedia.org/wiki/Vertical_interval_timecode
* https://en.wikipedia.org/wiki/EIA-608
* https://en.wikipedia.org/wiki/High_Definition_Compatible_Digital

Linux checks passed. Initial cargo test ran 1,002 tests and cargo clippy emitted no warnings. python3 .claude/skills/verify/check.py filters-rest passed with the final scale regression and all 49 FFmpeg help checks.
