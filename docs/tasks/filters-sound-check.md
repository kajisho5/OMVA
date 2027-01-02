# Review of #222

| Requirement | Check and gap |
| --- | --- |
| Chain error closes stream | Failed pushes retained meter spools and delay buffers. Move stage ownership into the call until success. |
| Readings after finish | A sink rejecting a delay tail left an upstream meter visible. Publish only after the last stage succeeds. Previously emitted external bytes cannot be withdrawn. |
| ITU-R BS.1770-5 Annexes 1 and 3 | Reviewed 400 ms, 75% overlap, gates, LFE exclusion and surround gains. Short inputs use the local loudness rule. No full certified meter suite or arbitrary speaker layouts tested. |
| Delay | For input x use x[n] + wet × x[n−delay], zero extension through the retained tail. No official chain vectors identified. |

Both new tests failed before repair. Isolated tests 38 passed. All 11 mutations detected (publication, finite validation, closure, secondary clock, buffering, final alignment, stage ownership and draining).

Python/NumPy seed 222 generated 512 raw f64le streams from 8/16/24/32-bit values, 1–8 channels, 8–192 kHz including empty, single frame, silence, full negative scale and 1024±1. Random delay and wet gain followed by levels. All 512 output sequences matched the equation, zero wrong or rejected. FFmpeg 9.1 read all 455 nonempty outputs back bit exactly. All 2048 partial-byte, NaN and infinity inputs rejected. No panics or 10 s timeouts. Combined run 24.94 s and maximum child RSS 92852 KiB including external tools. No additional stage copies. The random comparison covers PCM, not every loudness reading or filter combination.
