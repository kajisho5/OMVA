# Check of #270 at 39d56b0

Run python3 tests/check-full-adpcm/run_tests.py in a checkout containing the pinned commit. The script builds the actual ADPCM files in scratch with a local error adapter. No codec or shared files changed.

* Tested all 256 stereo code bytes with each of the seven required Microsoft predictor pairs. All 1,792 blocks matched the initial signed samples, independent channel history, high nibble on the left, signed reconstruction, clipping and next-step adjustment from [Multimedia Data Standards Update](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/Docs/RIFFNEW.pdf), pp. 22–25. Checked Yamaha opposite-sign channel steps and saturation separately, using the step limits under review and [Yamaha ADPCM](https://wiki.multimedia.cx/index.php/Yamaha_ADPCM).
* Found a coverage limit. The same script makes a mono Microsoft WAVE with three frames, eight bytes per block and four bits of zero padding. On p. 24 the padding is (8 − 7) × 8 − (3 − 2) × 4 = 4 bits. AudioFile::read rejects it with "samples per block do not match WAVE alignment". The script prints this case. No silent PCM differences in the tested cases. No fix in this inspection.
* Rejected 2,048 differing fact counts beyond an eight-frame payload. Six separately compiled errors failed the checks. Swapped predictor histories, unsigned residuals, doubled step adaptation, off-by-one clipping, wrong Yamaha sign and a reduced Yamaha step limit.
* Linux only. No external codec comparison, XA, IMA, CAF, Dialogic or full integration run in this independent check.
