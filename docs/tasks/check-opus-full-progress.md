# Opus packet loss checks on #267 at bb9e83f

Used the released module directly on Linux, including the high-rejection resampler. Run python3 tests/check-opus-full/run_tests.py /path/to/libomva.rlib /path/to/opus_newvectors. No implementation files changed.

* [RFC 8251 §11](https://www.rfc-editor.org/rfc/rfc8251.html) vectors 02, 03 and 04. Compared every packet's final range and checked 48 kHz duration and channel layout. Counts were 1,185, 998 and 1,265 packets or 1,201,440, 1,015,680 and 1,278,240 samples per channel respectively.
* After every 31 packets starting with the first, compared one 120 ms loss with the same gap split into 2.5, 10, 60, 7.5 and 40 ms. All samples matched, including the next 20 ms of stereo silence. The gap was silent from 60 ms onward. These are consistency and decay checks, not a normative concealment algorithm.
* Rejected 2,048 different code 2 packets with a 1,275-byte first frame size and only two body bytes. Detected six erroneous output variants, wrong channels, zero range, half duration, short interleaving and changes to the first and last samples.
* [RFC 6716 §§3.2.4, 4.4–4.5](https://www.rfc-editor.org/rfc/rfc6716.html). No assertion of full Opus support, listening quality, missing prediction state or the other nine vectors. Those remain unresolved in #267.
