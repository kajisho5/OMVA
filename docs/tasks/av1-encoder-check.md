# AV1 encoder check against #106

| Requirement | Evidence | Remaining gap |
| --- | --- | --- |
| AV1 sequence header, color_config and profile constraints | 8/10/12 bits, mono, 420, 422, 444, rounded-up chroma, 1x1 and odd frames | No exhaustive level or color metadata audit |
| Frame header, show_existing_frame and lossless reconstruction | Repeated pictures and full byte comparisons | No optimality claim for lossy coding |
| IVF transport outside the codec specification | Check FourCC, dimensions, time base, count, lengths, timestamps and exact EOF | No multi-gigabyte test |
| Output on rejected input | Stage beside destination, flush before naming, refuse replacement | Disk exhaustion not simulated |

A 1x1 input with sample 1024 in picture five at 10 bits failed but left 188 bytes with a header promising five frames and only four available. The same case now fails without a final or partial file. The regression also checks empty input and existing content. A separate example test creates a competing file after staging.

Python seed 106, 512 raw files, random dimensions within 116x110 and one to three copies of a random frame. Readers were libaom and dav1d via their command-line front ends. First reader 512 exact, 0 wrong, 0 rejected. Second reader 48 exact, 0 wrong, 0 rejected. Four length cases per file (empty, minus one, plus one and one byte, with repeated empty cases) gave 2,048 refusals, no false success, panic or 10 s timeout. These exercise raw input, not corrupted compressed streams. No applicable official raw-to-IVF expected-output corpus identified. No full decoder suite claimed.

31 isolated module tests and the pinned component verification passed. Twelve example mutations detected after extending tests for empty input and late replacement. Changes covered frame stride, empty check, count, denominator, swapped dimensions, FourCC, timestamp, record size, batch advance, overwrite, default rate and batch size. The late replacement mutation failed the Rust example test.

Mixed subprocess run 89.82 s, largest child RSS 36852 KiB. A separate 4096x2304 zero 420 frame encoded in about 396 ms at 70320 KiB and decoded exactly. No extra picture copy for staging. Timing includes process startup and concurrent work.
