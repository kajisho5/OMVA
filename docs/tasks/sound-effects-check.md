# Audio effects review of #163

| Basis | Checks | Limit |
| --- | --- | --- |
| Linear wet/dry mix | Full wet selects delayed or equalized sample directly. Zero depth bypasses modulation after validation. | Fractional mix still uses floating arithmetic |
| Mid/side and complementary crossover | Unity width and two unity ratios return input exactly. Preserve validation, channel order and mixed ratios. | No listening test or HRTF model |
| W3C Audio EQ Cookbook, peakingEQ | Checked normalized coefficients, zero-gain impulse and original example | No extensive response sweep or independent de-emphasis corpus |

A 1e-20 sample was erased beside a unit sample at width one or when replacing a unit sample with a delayed quiet impulse. Both tests failed before repair. The isolated tests and existing example passed. Twelve changes were detected across full wet, width, three compressor conditions, stereo validation, width limit, delay, oscillator, frequency limits, tremolo and side scaling.

Python seed 163 generated 512 raw floating PCM files from random signed 16-bit samples with attenuated impulses, one to eight channels, 8–192 kHz, one to 1500 frames. All 512 matched independent NumPy delay interpolation and identity expectations exactly, zero wrong or refused. Invalid channel count, empty, NaN and over-range samples yielded 2048 refusals with no false success, panic or 6 s timeout. 6.72 s mixed run, largest child RSS 21732 KiB. No file writer or official effect vectors identified. Maximum duration and cross-platform results unverified.

Avoid the filter passes on identity settings. Reserve stereo or six-channel output once after validation.
