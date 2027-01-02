# Media checks

Implemented native-grid luma block and focus scores, black borders, scene
thresholding and representative histogram selection, a one-second uniform
field general flash counter, and PCM peak, RMS, crest and track gain.

Linux cargo build --lib and python3 tests/media-checks/run_tests.py passed
with dev debug information off. The boundary test counts both axes. Changes to
the exclusive crop end, flash pairing divisor and peak dB offset each failed
a different assertion. No cross-platform check.

Remaining limits: the general flash counter needs relative luminance from
the caller and does not cover saturated red or localized flashes. It cannot
certify safety. No proprietary DR score or ReplayGain 1.0 filter. Track gain
uses OMVA integrated loudness and a caller-supplied target on 44.1/48 kHz
mono or stereo PCM16. No CLI integration.
