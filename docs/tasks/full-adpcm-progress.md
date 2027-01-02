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

## Files

Added WAVE with fact, CAF ima4 with pakt, VOX and raw or RIFF-wrapped
Mode 2 Form 2 XA. Decode incrementally or collect a bounded output.
For ima4 the second preamble in a continuous stream can hold 19584,
index 54 with a previous reconstructed value of 19590. The next code
8 gave 19430 in FFmpeg 9.1, distinguishing continuous reconstruction
from restarting at 19584. Use the header on a discontinuity.

Initial runs matched decoded samples for 24 WAVE and CAF files and
eight four-bit XA streams. FFmpeg 9.1 psxstr returned 4032 samples
starting at -32768 both with and without the eight-bit flag when
the first coded byte was 0x78. The eight-bit case should produce
2016 samples starting at 30720. Cross-check this format separately.
Nine Rust tests passed including 16384 damaged inputs.

## Interoperability

The full comparison covers mono and stereo WAVE, CAF, raw sectors
and RIFF CDXA. It forces all seven MS pairs in each channel and reads
a synthetic WAVE using every predictor index from 0 through 255 in
both channels. The last case reaches a positive 2147483648 intermediate
before dividing by 256. The MS header calls the delta an int on page
23 and reads a word on page 24. FFmpeg 9.1 output for predictor 0,
two zero samples and code 1 was 32767, -32768 and -1 for 7fff,
8000 and ffff. Treat the field as signed, reject values below 16.

The 11025-frame external CAF has 47 trailing frames. Reading the file
from disk with FFmpeg 9.1 removes them. Its entire output matches the
default iterator. WAVE comparisons use the full padded blocks and
check fact independently. The eight-bit XA comparison unpacks each
signed column, expands its shift and computes the filtered recurrence
independently. All four explicit filters and automatic mode pass in
both envelopes and at both rates and depths.

Checked the format-specific rules in the Multimedia Standards Update.
Write the OKI emphasis word and report it on input. Use one-byte
alignment for continuous WAVE output and require the published rates.
Read and write the separate Dialogic 0203 tag for mono 6 or 8 kHz.
Ten focused tests passed including rate and alignment errors.

## Using the example

Input and output PCM are interleaved signed 16-bit little endian. Use
fresh paths. Run cargo build --release --example full_adpcm first.

```sh
target/release/examples/full_adpcm write in.pcm ms.wav ms 2 4 44100 1024
target/release/examples/full_adpcm write in.pcm y.wav yamaha 2 4 44100 1
target/release/examples/full_adpcm write in.pcm q.caf ima4 2 4 44100 68
target/release/examples/full_adpcm read ms.wav ms.pcm
target/release/examples/full_adpcm write xa.pcm disc.str xa 2 8 37800 raw
target/release/examples/full_adpcm disc disc.str recovered.pcm 0
```

Append two predictor IDs to a write command for forced MS or XA
selection. Raw pack and unpack take codec, channels, bits and bytes
per block after the two paths. Keep the stream instance for successive
blocks. XA fills the last sector with silence and reports emphasis.
The decoded PCM is at the original rate before playback processing.

## Final measurements

Using n9.1, decoded PCM matched in 24 signal and noise cases, 14
forced MS cases and eight FFmpeg-authored WAVE and CAF files. XA
matched in 40 four-bit comparisons and 40 independent eight-bit
comparisons. Six additional 60.03-second, 44100 Hz stereo sweeps
matched byte for byte including the longer payloads in padded WAVE
mode. Debug and optimized builds matched on 269 outputs and reports
on Linux x86-64.

After the format corrections, cargo test passed 1004 with zero
failures or ignored tests. cargo clippy and cargo clippy --example
full_adpcm passed. python3 .claude/skills/verify/check.py full-adpcm
adpcm passed 2/2. All 11 deliberate faults were caught in isolated
copies. See draft PR #270 for the list and reference URLs. No macOS
or Windows run was available.
