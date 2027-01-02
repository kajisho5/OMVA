# Independent check of #243

RFC 6184 §5.7 and RFC 7798 §4.4.2. Check the AVC STAP-A forbidden bit and maximum NRI across all nested units. The previous extension fixture claimed zero priority while carrying priority 3. Use a matching outer header for the valid case and explicitly exercise mismatches in the rejection cases. HEVC AP needs at least two units and the lowest LayerId and TID independently, possibly from different units. Reject the entire inconsistent aggregate before publishing a prefix. A discarded packet increments the receiver counter.

- The added regression failed before the change. All 14 isolated Rust tests including two support tests passed. Detected 7/7 mutations in AP count, layer, TID, both minimum operations, maximum priority and the forbidden bit.
- Seed 243. 512 generated HEVC aggregates recovered every NAL in order. All 2048 header or length errors suppressed every unit. The repository test also ran 8192 generated changes and truncations across SDP, control, feedback and media input.
- Ran tests/full-rtp-rtsp/run_tests.py with the isolated optimized example, overflow checks and pinned FFmpeg 9.1 on IPv4 loopback. Passed AVC/AAC and HEVC/Opus on both transports plus TS over TCP. The five recordings spanned 65.43–66.07 seconds and playback 62.79–62.95 seconds. The tests used generated signals, TCP Digest and UDP Basic as in the original harness.

No full workspace run, remote network tests, sustained load, exhaustive transport combinations or byte-level equivalence claim for live sessions. Authentication and shared files are unchanged.
