# Independent check of #123

| RFC 9639 | Result |
| --- | --- |
| §8.2 STREAMINFO | Added a one-sample, eight-channel case checking block bounds, both frame lengths, sample rate, channels, depth and total. |
| §9.1 framing | Covered the last short frame, rate fields and CRC. Near-36-bit totals remain unallocated. |
| §9.2 subframes | Sample comparison across 8, 16, 24 and 32 bits. The sweep does not establish exhaustive LPC or non-byte-depth coverage. |

The original repeated empty vector discarded its reservation for seven of eight channels. The reservation assertion failed before the fix. Allocate each plane independently so it can hold the entire block before the first push. No sample mismatch found.

Python seed 123 generated 512 signed PCM files with 1–8 channels, silence and random values, rates 8000–192000 including 12345, lengths including 1, 15, 16, 256, 257, 4096 and 4097. All 512 outputs were byte-identical before and after, and decoded exactly with both FLAC 1.5.0 and FFmpeg 9.1. Zero wrong or refused. 2048 invalid calls (empty PCM, zero rate, nine channels and invalid 12-bit sign extension) rejected without output, panic or timeout. These are raw input and parameter tests. This writer does not consume FLAC bitstreams. No official raw encoder input suite identified in the RFC.

Harness elapsed 26.04 s, peak child RSS 32300 KiB. Focused Cargo tests passed 13/13 before final coverage additions, final isolated suite 14/14. Detected 12/12 injected faults across reservations, coded numbers, CRCs, bit counts, parameter bounds and STREAMINFO. Five initial survivors prompted complete-stride invalid format cases and the single-sample header test.
