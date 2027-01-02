# Sound effects

Implemented offline processing for 1 to 8 channels at 8 to 192 kHz. Each call
resets state. PCM uses finite f64 samples with magnitude at most 64. Output is
unclipped. Stereo width, crossfeed and surround take stereo input. Convolution
returns its tail. Feedback echo ends at the input length. Repair interpolates
short bounded clips and isolated clicks.

Linux cargo clippy and python3 tests/sound-effects/run_tests.py passed with
CARGO_PROFILE_DEV_DEBUG=0. The second repeat hid a reversed feedback sign.
Checking the first repeat detected it. Incorrect surround difference and CD
de-emphasis time constant also failed. No cross-platform or listening test.
