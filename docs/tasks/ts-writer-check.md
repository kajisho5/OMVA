# Independent review of #139

| Requirement | Result and gaps |
|---|---|
| H.222.0 §§2.4.3–2.4.4 | Check payload starts, adaptation flags, stuffing, PCR reserved bits and null packets against this writer's fixed profile. Other legal TS profiles can differ. |
| H.222.0 Table 2-21 | Check PES control, PTS/DTS prefixes and markers and reject unbounded lengths on audio. No timestamp wrap or buffer simulation. |
| ETSI EN 300 468 Annex D | Checked AC-3 descriptor tag 0x6A. No broadcast receiver validation. |
| Reassembly | PAT and PMT compared with generated values. An unbounded final video PES does not prove completeness. |

Sources are the H.222.0 June 2021 and EN 300 468 V1.17.1 editions in
#139. The regression failed on the first flipped PAT start bit before
repair. Three focused tests and the Python verify function passed.
Tests detected all 12 mutations to PCR timing, CRC, PSI start, null
control, PCR reserved bits and padding, adaptation flags and padding,
PES control, audio length, timestamp markers and continuity.

Python seed 139, pinned FFmpeg, 512 AAC inputs from random mono/stereo
16/24/32-bit PCM at 32/44.1/48 kHz and 64/96/128 kbit/s. Independent
Python payload extraction matched all 512, 0 wrong, 0 rejected. This
tests generated elementary inputs and our mux, not arbitrary TS files.
2048 PSI and PCR corruptions rejected by a separate extract driver
without panic or timeout. MediaInfo recognized AAC. FFmpeg decoded
H.264, HEVC, AAC and AC-3 identically to the elementary references.
17.64 s for the random script, peak child RSS 30496 KiB. No clear
memory waste measured on these short streams. Linux isolated optimized
example with error stub and overflow checks. No official corpus,
maximum-size, full cargo test, clippy, check.py or cross-platform result.
