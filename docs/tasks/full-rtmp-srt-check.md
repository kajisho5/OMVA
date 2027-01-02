# Independent check of #254

Checked c0b6851 in a separate worktree. This test-only branch targets main. It does not add library exports or duplicate the implementation. From the #254 checkout with CHECK pointing to this branch's tests/check-full-rtmp-srt directory, run the following.

```sh
cargo build --release --lib --example full_rtmp_srt
rustc --edition 2021 --test "$CHECK/packets.rs" --extern omva=target/release/libomva.rlib -o /tmp/packet-check
/tmp/packet-check
cargo test --lib rtmp_srt::
python3 tests/full-rtmp-srt/run_tests.py
```

- RTMP 1.0 §5.3 and draft-sharabayko-srt-01 §3. Independently constructed 512 RTMP events and 512 SRT data packets. Checked exact wire bytes and reconstructed fields, chunk IDs from 3 to 65599, ordering of the stream ID, extended timestamps including equality and repeated headers. Rejected 1024 short chunks and 1024 incomplete or empty datagrams.
- The new test detected 7/7 temporary changes to ID bias and endianness, message stream endianness, timestamp boundary, ordered and retransmission flag positions and payload start.
- 13/13 focused library tests passed. FFmpeg 9.1 loopback passed, including the extended timestamp case. RTMP recorded 65.486 s and played 66.063 s. Four SRT cases recorded 65.471–65.511 s and played 64.605–64.630 s. The 32-byte key case recovered a deliberately dropped packet. The peer ended SRT playback with 0–2 unacknowledged packets. No claim about delivery beyond that cutoff.

No remote services, long sessions, cross-platform runs or review of cryptographic security. These checks measure protocol interoperability and packet handling.
