# RTP and RTSP progress

Single NAL H.264 and HEVC with FU-A or FU without DON, one AAC-hbr AU, Opus packet or complete MPEG-TS group. Caller sets marker, SSRC and clock. Batch receive validates sequence, timestamp and source. Canonical loopback SDP including the six-channel AAC example configuration, empty RTCP RR plus SDES CNAME and minimal RTSP 1.0 OPTIONS, DESCRIBE and OK messages. No socket session manager, SETUP/PLAY, RTP extensions, aggregates, general SDP, report statistics or media decoding.

Linux python3 tests/rtp-rtsp/run_tests.py and cargo clippy --example rtp_rtsp passed. Reversed input across sequence wrap, loss, duplicates, known AU and FU bytes and short reports checked. Injecting a wrong FU type or SDES length caused assertion failures. No full suite, program verifier, live peer or other platform validation.

https://www.rfc-editor.org/rfc/rfc3550
https://www.rfc-editor.org/rfc/rfc3551
https://www.rfc-editor.org/rfc/rfc4566
https://www.rfc-editor.org/rfc/rfc2326
https://www.rfc-editor.org/rfc/rfc6184
https://www.rfc-editor.org/rfc/rfc7798
https://www.rfc-editor.org/rfc/rfc3640
https://www.rfc-editor.org/rfc/rfc7587
https://www.rfc-editor.org/rfc/rfc2250
