# Independent check of #114

| Vorbis I (2020) | Finding |
| --- | --- |
| Appendix A, chained links | The example silently concatenated 8 and 16 kHz mono links into 19200 bytes of unlabelled PCM. Refuse changes to rate or channel count at the raw output boundary. The library still supports chaining. |
| RFC 3533 §6 | A truncated second link returned an error but replaced existing output with 6400 partial bytes. Stream to a new sibling file and rename only after successful flush. |
| §2 packing | Added a ninth-bit crossing case that catches consuming a bit from the wrong octet. |
| §4 and Appendix A.2 | Tested priming, channel order and sample counts. Floor 0, residue 0, arbitrary start offsets and multiplexing were not covered by the random sweep. |

Seed 114, 512 libvorbis files via FFmpeg 9.1, 8–48 kHz, 1–8 channels, quality 1–7, 16/24/32-bit random PCM and silence. 512 correct within 2e-6, zero wrong or rejected. Maximum absolute f32 difference 4.77e-7 after native channel mapping and initial half-block alignment with skip_manual. 2048 damaged files (truncation, signature, CRC, late link truncation) refused without panic, timeout, stale temporary files or changes to the sentinel destination. Elapsed 62.79 s, maximum child RSS 33456 KiB. The temporary file needs space for the decoded PCM, and rename semantics on other platforms remain untested.

12 focused Cargo tests passed. The isolated example passed the expanded 20-stream Python integration run. All 12 injected faults detected in exhaustion, cursor, read width, mask, integer width, CRC, header and comment parsing after adding one cross-byte assertion. No official archive located. No Vorbis writer here. Maximum setup budget not allocated.
