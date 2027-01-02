# Packet clock check of #268 at e978983

Run python3 tests/check-opus-encoder/run_tests.py /path/to/libomva.rlib against the optimized encoder branch. Tested on Linux. No shared files or encoder changes.

* Tested 576 silent packets. PCM rates of 8, 12 and 16 kHz, one and two channels, 64,117 / 96,749 / 128,001 / 510,000 bits per second. Twelve packets per run, changing duration between 2.5 and 60 ms, both constant and capped variable sizes. Every CBR prefix had floor(total 2.5 ms ticks × bps / 3200) bytes. VBR stayed within the same cumulative ceiling. Channel count, duration and entropy range matched on decoding.
* Rejected 2,048 distinct incomplete stereo inputs and then matched a fresh encoder byte for byte. Independently checked the 40-byte, 2.5 ms, 128 kbps stereo silence packet against [RFC 6716 §§3.1 and 3.2.5](https://www.rfc-editor.org/rfc/rfc6716.html). Detected changes to the stereo flag, configuration, count, padding length, payload and final padding byte.
* This checks framing and state on the implemented subset. It does not verify non-silent CELT, hybrid, 6 kbps, libopus waveform quality or the selector on arbitrary music.
