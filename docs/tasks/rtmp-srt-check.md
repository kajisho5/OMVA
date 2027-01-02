# Independent review of #195

| Reference | Findings and limits |
|---|---|
| Adobe RTMP 1.0 §§5.2, 5.3.1.2.1 and 5.3.1.3 | A stream stopped being representable at 16,777,215 ms. Encode the 24-bit sentinel and full 32-bit time, repeat on type 3 continuations and reject conflicting repeats. Retain a single reusable header buffer. Only default-size consecutive media chunks. |
| draft-sharabayko-srt-01 §§3.1 and 3.2.4 | Checked single-packet flags, 31-bit sequence, message number and light ACK. No encryption, session negotiation or retransmission engine. |

* Seed 195 generated 512 offline audio/video chunk streams with random stream IDs and time values through u32::MAX, lengths including 1, 127, 128, 129, 257 and 4 MiB. All 512 reserialized byte-exactly against Python, 0 wrong, 0 refused. Independent Node reader verified all headers, continuation timestamps and payloads. These are opaque media bytes.
* 2,048 truncated or invalid channel, type and length records all refused without panic, false success or 10 s timeout. Python batch including tools 4.90 s, peak child RSS 47,356 KiB. Timestamp regression failed before, both isolated tests and original loopback example passed. Detected 12/12 mutations.

No official corpus verified. SRT coverage is limited to local tests. No public servers contacted, full workspace and other systems untested.
