# flac-encoder progress

## Stage 1 — RFC 9639

Read interleaved signed PCM with sign extension and write STREAMINFO including MD5, coded frame numbers, CRC-8 and CRC-16. Choose independent, left-side, side-right or mid-side stereo by encoded bit cost. Subframes consider constant, verbatim, fixed prediction up to order four, integer LPC and wasted bits. Search both Rice methods and escaped partitions up to partition order eight.

The generated script passed 137 cases using the existing flac_decode and pinned FFmpeg 9.1, checking decoded bytes, total samples, sample rate, channels, bit depth and independent MD5. Cases include every depth from 4 to 32, one to eight channels, rate and block size variants, short last frames, 33-bit side arithmetic and frame numbers crossing 127. No decoder changes.

## Next

Measure throughput, optimize, test damaged inputs and run repository checks.
