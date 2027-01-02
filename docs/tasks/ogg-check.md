# Independent review of #137

| Requirement | Findings and limits |
|---|---|
| RFC 3533 §§5–6 | Checked page sequence, flags, CRC, lacing, continued packets and termination. No multiplexing, chaining or loss recovery. |
| RFC 7845 §§5.1–5.2 | Reject impossible channel counts, truncated channel maps, invalid decoded channel indices and overlong vendor/comment fields. Check remaining bytes before walking entries. No audio decoder changes. |
| RFC 9639 §10.1 | Compared mapping signature and metadata counts. No exhaustive FLAC metadata or split header validation. |
| Vorbis I | Checks signatures and order only. Codec payload and comment semantics remain unverified. |

The mapping and comment regressions failed before repair. Four focused
tests passed. Isolated tests detected all 12 changes to polynomial,
continuation, family count, channel index, comment and vendor lengths,
BOS, EOS, lacing size, terminator, unfinished granule and sequence.

Python seed 137 and pinned FFmpeg generated 512 Ogg streams with Opus,
Vorbis and FLAC from 8–48 kHz, mono/stereo, 16/24/32-bit random PCM.
Independent comparison of page flags, granules, lacing and body bytes
after rewriting serials found 512 correct, 0 wrong, 0 rejected.
2048 signature, sequence, checksum or body changes all failed without
output, timeout or panic. MediaInfo recognized all three rewritten
formats and FFmpeg decoded all three in the existing Python verify test.
The generator and checks took 20.8 s, peak child RSS 35340 KiB.
Release the original file buffer after packet reconstruction.
Linux isolated optimized example with overflow checks and error stub.
No complete official vector suite, maximum file, full cargo test,
clippy, pinned check.py or cross-platform result.
