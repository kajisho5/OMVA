# ADPCM

Based on main e7df6cc and codex/check-adpcm a3d0a10. Preserve the
original mono vectors. Add channel-aware packets and real file workflows.

## Yamaha evidence

The Y8950 manual section 1.4 gives the sign and quantizer equation
and Table 1-2 gives multipliers 0.9, 1.2, 1.6, 2.0 and 2.4. A constant
code of 0 gave 15,30,45 and code 1 gave 47,94,141 in FFmpeg 9.1, fixing
the initial step at 127. Repeated 7 then 8 gave 32767 then 29695,
26935 and 24456, consistent with a maximum step of 24576. A 10000-code
probe distinguished floor from nearest at fixed-point denominators
64 through 1024. Only truncating the multiplier to 1/256 matched all
samples. Stereo f7 01 ff 08 gave pairs (238,-238), (352,-200),
(-159,-711), (-240,-630). Low nibble first, independent histories.

## Stateful blocks

Added independent left and right state, 3- and 4-bit IMA WAV, 34-byte
ima4 packets, Dialogic, Yamaha, MS with all seven required pairs plus
extra coefficients and XA groups with four predictive filters and 4-
or 8-bit samples. Search MS predictors and starting deltas using squared
reconstruction error. The original mono entry points now share these
paths. Replaced the old Yamaha refusal assertion with exact decoded PCM
and retained malformed-input rejection.

A Dialogic vector starting ab ca 2b ef 4e c4 ae distinguished truncation
of the sum (step 173, code 14, difference 281) from truncation of each
term (280). Added the regression. FFmpeg 9.1 mono and stereo, 12288
samples each, agreed exactly after correction. Initial differential
tests matched all four XA filters, both IMA depths and all stereo file
probes including consecutive ima4 packets with predictor continuity.
