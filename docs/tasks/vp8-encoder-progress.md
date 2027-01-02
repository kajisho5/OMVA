# VP8

Implemented a key-frame encoder using 4x4 DC-only coding, planar 8-bit 420
and a single token partition. The update probabilities are numerical data
from RFC 6386 section 13.4. No inter prediction, AC or adaptive quantization.

Linux cargo clippy and python3 tests/vp8-encoder/run_tests.py passed.
Changing sync, DC magnitude and sign failed distinct checks. A 33 by 17
block pattern decoded in ffmpeg 9.1 to all 867 expected samples. No
cross-system comparison or general VP8 quality assessment.
