# Independent CRC and slot count check for #282

Checked b1ea3ab on Linux. Only test and progress files changed. Run python3 tests/check-mpeg-audio/run_tests.py /path/to/mpeg_audio_codec after building the example in the pinned tree. I compiled the example and its path module directly with rustc --edition=2021 -C overflow-checks=yes against a local optimized OMVA library with the same math and header reader.

## Layer I joint stereo

[ISO/IEC 11172-3](https://raw.githubusercontent.com/hch54237/Otonashi/b7e134a8453fe4d72fd963039c88d1de3c229c10/documentation/references/ISO-IEC-11172-3.pdf), §§2.4.1.5 and 2.4.3, Table B.5 and Figure A.9. Direct polynomial division with initial state 0xffff and polynomial x^16 + x^15 + x^2 + 1. Cover header bits 16–31 and transmitted allocation bits. For boundary b there are 2b + (32 − b) four-bit allocation codes, because the upper bands transmit one shared allocation. The four payloads therefore protect 18, 20, 22 and 24 bytes of allocation.

* All 32 frames of 384 kbps, 48 kHz silence matched the known PCM in both decoders. OMVA accepted all four independently calculated check words. With -err_detect crccheck the pinned FFmpeg 9.1 reported CRC mismatch at **every** boundary, even with exit status zero and unchanged PCM. The syntax count supports OMVA on this test. No claim about the internal cause of the external diagnostics.
* OMVA rejected all 2,072 damaged frames including 512 distinct toggles per boundary and six deliberate calculation errors at each boundary. Inverted initial state, complemented result, swapped byte order, extra header bits and two incorrect allocation lengths.

## Layer II

Encoded 103 stereo frames per rate with CRC. Every cumulative byte count was within one slot of the exact rational duration. Decoded PCM in both readers was exactly silent, with no FFmpeg CRC diagnostic.

|Hz|kbps|Bytes|
|---:|---:|---:|
|44100|192|64574|
|48000|256|79104|
|32000|192|88992|
|24000|128|79104|

No independent low-rate allocation-table review, perceptual tests, nonzero signals or free-format checks in this pass.
