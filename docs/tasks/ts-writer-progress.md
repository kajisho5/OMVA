# ts-writer: packetize AVC, HEVC, AAC and AC-3 at constant bit rate

## Implementation

Emit 188-byte packets with PAT, PMT, CRC, per-PID continuity, PES timestamps, adaptation stuffing, null packets and PCR timing from exact transmitted byte counts. Include a reader for this emitted profile. Supply Annex B video, ADTS AAC and framed AC-3. Use DVB AC-3 signaling.

## Verification

Two isolated unit tests and the generated script passed. At 1,504,000 bit/s a 100 ms interval gave 100 packets and four PCRs with the expected arrival times. A four-track round trip recovered each payload. For each of the four codecs, ffmpeg n9.1 decoded the output identically to the source elementary stream. Changing the PCR reference byte or CRC polynomial failed rate_and_pcr. Breaking continuity failed both tests.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Single program with at most 16 tracks. Caller supplies PES boundaries, ordered transmission times and PTS/DTS. No wraparound, scrambling, Annex B conversion or decoder buffer simulation. Output cap 256 MiB and minimum rate 500 kbit/s. Verification reader is limited to the writer profile. No hardware receiver tests. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.222.0-202106-S!!PDF-E&type=items
- https://www.etsi.org/deliver/etsi_en/300400_300499/300468/01.17.01_60/en_300468v011701p.pdf

## Repository checks

On Linux, cargo test passed (701 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py ts-writer passed (1/1) with the pinned ffmpeg toolchain.
