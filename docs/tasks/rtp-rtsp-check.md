# Independent review of #194

| Specification | Findings and limits |
|---|---|
| RFC 6184 §5.8 / RFC 7798 §4.4.3 | Allow empty AVC FU payloads and ignore the reserved R bit on receipt. HEVC still rejects empty fragments. No DON or aggregation. |
| RFC 3640 §3.1 | Require a marker for the supported single complete AAC AU on both paths. Callers previously using marker=false must supply true. |
| RFC 3550, 3551 | Tested sequence wrap, ordering, mixed sources, payload type, timestamp, marker and FU headers. Preallocate the packet list and use in-place sorting. |
| RFC 4566, 2326, 2250, 7587 | Original example exercises SDP, RTSP, compound reports and payload wrapping. No media decoding or live sessions. |

Python seed 194 produced 512 shuffled offline batches, half AVC and half HEVC, variable MTU, timestamps, sizes and sequence wrap. AVC included empty fragments and varied R. All 512 reconstructed exactly, none refused or wrong. Repacketized output was read with dpkt for RTP headers and an independent Python field and FU reader for exact reassembly. These are framing tests, not playable bitstream comparisons.

All 2,048 altered payload type, timestamp, SSRC or FU type batches refused, no false success, panic or 10 s timeout. Whole comparison 8.17 s, max child RSS 13,696 KiB. Two regressions failed before. Three isolated tests and the original example passed. Detected 12/12 mutations.

No official corpus verified. No live peer, full suite or cross-platform comparison.
