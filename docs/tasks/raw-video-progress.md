# Raw video progress

Read and write seven native grids with exact padding checks, progressive 8-bit Y4M streams with explicit rate and chroma, and single Hap sections with native BC1 or BC3 blocks. Rows are tight except v210. No arbitrary strides, interlaced or extended Y4M tags, Snappy, chunk tables, multiple images or texture transcoding.

Linux python3 tests/raw-video/run_tests.py and cargo clippy --example raw_video passed. Checked literal byte vectors, odd Y4M, truncations and padding. Temporary P010 shift and Hap type changes failed assertions. No full suite, program verifier, platform comparison or external differential run.

v210 https://developer.apple.com/library/archive/technotes/tn2162/_index.html
r210 https://wiki.multimedia.cx/index.php/R210
r10k https://wiki.multimedia.cx/index.php/R10k
uyvy https://learn.microsoft.com/en-us/windows/win32/medfound/recommended-8-bit-yuv-formats-for-video-rendering
p010 https://learn.microsoft.com/en-us/windows/win32/medfound/10-bit-and-16-bit-yuv-video-formats
y4m https://wiki.multimedia.cx/index.php/YUV4MPEG2
hap https://raw.githubusercontent.com/Vidvox/hap/master/documentation/HapVideoDRAFT.md
