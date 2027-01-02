# RTMP and SRT

Based on main 9e4a9e8, merged the shared codex/check-rtmp-srt at
a3dfdd3. This item has one existing module and one reviewed branch.
Keep the simple API. Add RTMP chunk multiplexing, AMF commands and the
full session lifecycle, then SRT handshake, timing, retransmission and
encryption. Media tests must only use 127.0.0.1.

## RTMP

Rtmp::accept and Rtmp::connect run the simple handshake, AMF0
NetConnection and NetStream lifecycle, negotiated chunk sizes,
acknowledgments, ping handling and stream shutdown. Chunks decodes
multiplexed formats 0–3 with extended channel IDs and timestamps.
The FLV example writes a new file and plays a file in real time.

```
cargo run --release --example full_rtmp_srt -- record 0 clip.flv
cargo run --release --example full_rtmp_srt -- play 0 clip.flv
```

The example prints its loopback port. Use a publishing peer for
record and a player for play. The RTMP URL is
`rtmp://127.0.0.1:PORT/live/clip`.

FFmpeg n9.1 sent a nonzero version word in C1. With a zero S1 it
echoed all 1528 bytes correctly. Accept that C1 and check the whole
nonce. An incoming stop command closes the stream without a reply.
The live test received 4669 tags in 64.497 seconds, then played them
back over 65.062 seconds. FFmpeg decoded 1617 frames. A second FLV
with the first coded frame at 16778170 ms and configuration at zero
played all 125 frames. Use the first coded packet as the scheduling
origin while retaining the wire timestamps.

## SRT

Srt::listen and Srt::connect implement HSv5 caller/listener live
message mode. Supply fresh socket IDs, initial sequence and cookie,
and fresh random salt and key material when connecting with encryption.
The listener accepts the caller's key material only after checking the
key wrap integrity. A received key update never replaces the local
send key. Keep one media direction per encrypted session. Start a new
session with fresh keys before the sender reaches its packet limit.
AES-CTR does not provide payload authentication.

For the example generate independent random nonzero decimal u32
OMVA_SRT_ID and OMVA_SRT_COOKIE for each run. Set OMVA_SRT_PASSWORD
to a fresh shared test passphrase for encryption. Omit the variable
and use zero key bytes for clear sessions. The final arguments are
local delay in milliseconds, key length in bytes and the input bit rate
in bits per second for playback. The example reads and writes raw TS.

```
cargo run --release --example full_rtmp_srt -- srt-record 0 clip.ts 100 32
cargo run --release --example full_rtmp_srt -- srt-play 0 clip.ts 100 32 800000
```

FFmpeg requested 160 ms, OMVA requested 100 ms, and both negotiated
160 ms. The first 6500000 recorded bytes agreed across clear, AES-128,
AES-192 and AES-256. The live peer stopped after decoding 64 seconds.
The sender reported 3–6 packets still awaiting ACK at that point.
This tests a bounded live subscription. Explicit sender finish requires
acknowledgment of every queued packet.

| Key bytes | Ingest span (s) | Playback span (s) |
| ---: | ---: | ---: |
| 0 | 65.510 | 64.635 |
| 16 | 65.504 | 64.835 |
| 24 | 65.510 | 64.976 |
| 32 | 65.471 | 65.026 |

Additional AES-256 loopback runs discarded packet 140 in each direction.
Both directions saw one NAK, one retransmission and no remaining gap.
The receiver also reassembled a 3000-byte AES-192 message across
sequence wrap after the first fragment was deliberately lost.

## Safety and limits

4096 malformed AMF/chunk inputs and 4096 damaged SRT handshakes or
control payloads completed without a panic. Thirteen isolated planted
mistakes failed tests. Live tests use 127.0.0.1 only. No RTMPE, SRT
rendezvous, network beyond loopback, other OS or side-channel audit.

## Concurrent session regressions

A final ACK after the other UDP socket closed could cause a refusal
before the kernel delivered an already queued SHUTDOWN. The regression
failed with OS error 111. Drain at most one receive window without
blocking and require an explicit shutdown for success. Refusal by itself
is an error. A repeated conclusion can precede the first fragment when
key derivation takes more than one retry interval. The fragment test
now processes each such handshake with the same checks as the session.

Reject empty or inconsistent key material, including a change in key
length during an encrypted session. Under concurrent builds the original
serial AES receiver missed 31 packets. Compute the same SubBytes equations
across the 16 byte lanes together. All 256 input values in each lane
agree with the single-byte calculation. A repeat with five concurrent
streams recorded about 65.5 seconds for each mode with zero gaps and
one recovered AES-256 datagram. Thirteen isolated mutations were detected.

With fixed timestamps, IDs, keys and salts, 1536 AMF/RTMP and SRT
packet pairs yielded identical bytes in unoptimized and optimized
Linux runs. The 1123800 bytes had SHA-256
e4e221c6b8c4ca75c63d529e36f431a47cc63306a6eb37af3630d5aba0dbdd2d.
An additional local harness exercised the connected SRT parser with
32768 mutated control and data packets under a 128 MiB address limit.
It rejected 23626. Mutations can also produce valid packets. No panic
or timeout occurred and the receive queue stayed within its window.

## Reversing connection roles

OMVA as caller connected to the FFmpeg listener for AES-256 SRT. The
negotiated delay was 210 ms. Sending lasted 65.471 s, receiving lasted
65.689 s, and the first 6500000 recovered TS bytes matched clear data.
FFmpeg decoded 1589 pictures during a 64 s live subscription.

An RTMP publisher connected to an FFmpeg listener also ran for 64.305 s
when the subscriber requested 64 s and ended cleanly. Letting that
listener read to publisher EOF yielded an I/O error after decoding all
1617 pictures. FFmpeg to FFmpeg with the same listener flags reproduced
the error after all 125 frames of a five-second control file. This is
an additional caller test. Both directions with OMVA listening passed
without errors through the end of the FLV.

## Validation

The extra cargo clippy --all-targets check reported 29 forbidden math
calls in existing test code across eight files outside this task. These
include tests/inputs.rs and src/mp3_tests.rs. No change to those files.

The final cargo test passed 822 tests including 13 RTMP/SRT tests.
Both cargo clippy and cargo clippy --example full_rtmp_srt passed.
The command python3 .claude/skills/verify/check.py full-rtmp-srt rtmp-srt
passed both components with the pinned FFmpeg n9.1 on Linux x86-64.
The five simultaneous sessions in the final independent harness measured
65.459–65.501 s of ingest and 64.611–66.065 s of playback. It required
zero gaps, a NAK and recovery both ways on AES-256, over 60 s of media
per direction, and matching first 6000000 bytes for each TS recording.
