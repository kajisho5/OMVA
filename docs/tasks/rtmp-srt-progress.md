# RTMP and SRT progress

Bidirectional simple RTMP v3 handshake with caller clock and nonce, type 0 and 3 audio/video chunks at default size, 24-bit nonextended timestamps. Clear SRT single data packets and light ACK over a connected UDP socket with caller-supplied negotiated IDs. Caller must set socket timeouts. No RTMP AMF session negotiation, multiplexing, encrypted traffic, SRT handshake, pacing, retransmission engine or full ACK scheduling. These APIs do not by themselves establish a streaming session with a server.

Linux python3 tests/rtmp-srt/run_tests.py and cargo clippy --example rtmp_srt passed. TCP loopback handshake and 257-byte echo, UDP loopback data and ACK, corrupt continuation and encrypted flags tested. Temporary chunk length and position faults triggered assertion failures. No remote peers, full suite, program verifier or other OSes tested.

https://veovera.org/docs/legacy/rtmp-v1-0-spec.pdf
https://www.ietf.org/archive/id/draft-sharabayko-srt-01.txt
