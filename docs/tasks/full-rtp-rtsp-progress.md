# RTP and RTSP

Started on main 9e4a9e8, merged reviewed 2b3335fc. Keep the batch API.
Add bounded streaming reordering, RTCP accounting and RTSP/1.0 sessions
on IPv4 loopback. Test both playback and recording against the pinned
executables over UDP and interleaved TCP. No external media peers.

## Loopback API

Use Session::new with a TcpStream accepted on 127.0.0.1. Pass an empty
track vector for ANNOUNCE/RECORD, or Track descriptions for
DESCRIBE/PLAY. The caller supplies a fresh session ID and optional Auth
with a fresh nonce. Poll with monotonic microseconds and the corresponding
NTP time. Received units are indexed by track. On playback set each
known RTP clock origin before SETUP and send units while Playing.
A unit is one NAL, AAC AU, Opus packet or group of whole TS packets.
Call finish at end of stream. An application controls its own deadlines.

The example writes an SDP, clock origins and a timed sequence of units.
Generate a fresh 16-digit hexadecimal OMVA_SESSION_ID for each launch.
For authentication also set OMVA_USER, OMVA_PASSWORD and OMVA_NONCE
(fresh random hex, at least 16 characters). Run the following commands
with separate FFmpeg peers. Port zero selects a free loopback port.

```
cargo run --release --example full_rtp_rtsp -- record 0 clip.rtp digest
cargo run --release --example full_rtp_rtsp -- play 0 clip.rtp basic
cargo run --release --example full_rtp_rtsp -- record-ts 0 ts.rtp 66
```

Use only on trusted loopback. Basic and the legacy RTSP Digest exchange
do not provide transport confidentiality. Recordings retain actual
arrival timing. Repeatable packet bytes require the same timing, RTP
header values and payloads. The test never opens an external media
connection.

## Clock regression

Computing each SR from the last sent packet produced backward DTS in
FFmpeg on B pictures and bursty AAC. RFC 3550 section 6.4.1 calls for a
sampling clock independent of adjacent packets. Retain the common
NTP origin from the first incoming reports. Advance it at the media
clock rate and freeze it during PAUSE. One duplicate AAC time remained
at startup when synchronizing only after sending data. The same
recording played without that error when given the initial SR before
the first packet or rtptime in RTP-Info. Publish both when available.

The unit tests exercise auth replay, state transitions, wrong session
IDs, fragmentation, aggregation, sequence wrap, duplicate and late
packets, gap expiry, RTCP statistics and 8192 damaged inputs.

## Executable results

FFmpeg n9.1 on 127.0.0.1. First to last media in seconds, measured
independently of setup. Each playback also decoded over 60 seconds
and at least 850 frames without an error on stderr.

| Source | Receive | Send |
| --- | ---: | ---: |
| AVC and AAC, interleaved TCP | 65.456 | 62.716 |
| AVC and AAC, UDP | 65.495 | 62.796 |
| HEVC and Opus, interleaved TCP | 65.504 | 62.900 |
| HEVC and Opus, UDP | 65.599 | 62.925 |
| MP2T over UDP in, interleaved TCP out | 66.029 | 62.799 |

The final local build caught nine isolated planted mistakes, covering
sequence wrap, jitter, fraction lost, AAC timestamps, nonce count
replay, pause state, NTP conversion, AU length and CSRC size.

The final Linux cargo test run passed 820 tests. Cargo clippy and
cargo clippy --example full_rtp_rtsp passed. The release command
`python3 .claude/skills/verify/check.py full-rtp-rtsp rtp-rtsp`
passed both components, including another five loopback round trips.
No other OS, remote peer or multicast validation. See draft PR 243.
