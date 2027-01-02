# Streaming audio filters

Merged the checked filter-sound, filter-resample, filter-stretch, sound-effects and media-checks branches on 11a5886. Took just the audio measurements from media-checks. The only shared change is the filters_sound module declaration. No program wiring.

## Interface

- Run `cargo run --release --example filters_sound -- catalog` for the 43 entries with input counts, descriptions, typed parameters, ranges, defaults and units. Config rejects misspelled names, repeated keys and out-of-range values with corrections.
- Pipe interleaved f64le through `cargo run --release --example filters_sound -- raw 44100 2 lowpass hz=3000 resample rate=48000 quantize bits=16 levels`. Measurements and the output format go to stderr. Use `--side PATH` before the first stage for one secondary stream.
- Chain::push accepts even a fragment of a channel group. Chain::finish drains stages in order. The push_with and finish_with callbacks request secondary samples by stage, local format and frame offset. Consult output() for channel/rate changes and readings() after finish for levels. An error closes the stream.
- Each call downstream is split into at most 1,024 frames. State includes delay lines, transform windows, resampler phase, overlap and dither state. The meter retains a 400 ms energy window and stores one scalar per qualifying 100 ms hop in a temporary file for the second gate, up to about 288 kB per hour. No track-sized PCM allocation.

## Verification

- `cargo test` passed 800 tests, `cargo test --examples` passed three. `cargo clippy` and `cargo clippy --examples` were clean. `python3 .claude/skills/verify/check.py filters-sound` passed 1/1 with the pinned tools. Ran all five material run_tests.py scripts successfully.
- All 43 catalog entries gave bit-identical PCM and identical readings with 1, 1,024 and all 6,159 interleaved scalars per call at 44.1 kHz. Also exercised 1–8 channels at 8, 11.025, 48, 96 and 192 kHz. For inputs wider than four channels the join test extracts a channel first to stay within eight output channels.
- Checked a 997 Hz tone, LFE-only silence, secondary clock after a delay and rate conversion, interleaving, quantization, phase and delayed tails. Rejected 4,096 damaged inputs (2,048 nonfinite bit patterns and 2,048 incomplete final channel groups).
- One-hour release run on Linux with overflow checks enabled, stereo at 8 kHz. Repeated 1,024-frame blocks of (index mod 37 minus 18) / 64 through lowpass, echo (4,096 frames), auto_gain, quantize and levels, shortening the last block each minute. Counted 57,600,000 output scalars using a discarding sink. Process RSS at 1, 10, 30 and 60 min was 1,588, 1,620, 1,620 and 1,620 KiB respectively.
- Six independent mutations of disposable source copies all failed their targeted tests (exit 101). Removed input finiteness validation, reversed the partial input buffer, advanced the resampling clock by one, reset the dither generator per sample, included LFE energy and offset the secondary stream by one frame.
- Not verified on macOS or Windows. The hour run covered the five-stage chain above. The format matrix samples the rate range and does not enumerate all parameter combinations.

## Sources

- https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-S!!PDF-E.pdf
- https://github.com/kajisho5/OMVA/blob/11a5886/docs/loudness-spec.md
- https://en.wikipedia.org/wiki/Root_mean_square
- https://en.wikipedia.org/wiki/Peak-to-average_power_ratio
- https://en.wikipedia.org/wiki/All-pass_filter
- https://en.wikipedia.org/wiki/Flanging
- https://en.wikipedia.org/wiki/Crossfeed
- https://en.wikipedia.org/wiki/Convolution
- https://en.wikipedia.org/wiki/De-emphasis
- https://en.wikipedia.org/wiki/Automatic_gain_control
- https://en.wikipedia.org/wiki/De-essing
- https://en.wikipedia.org/wiki/Discrete_cosine_transform
- https://en.wikipedia.org/wiki/Dither
- https://en.wikipedia.org/wiki/Dynamic_range_compression
- https://en.wikipedia.org/wiki/Noise_gate
- https://en.wikipedia.org/wiki/Wiener_filter
- https://en.wikipedia.org/wiki/Window_function
- https://www.dsprelated.com/freebooks/pasp/Windowed_Sinc_Interpolation.html
- https://www.mdpi.com/2076-3417/6/2/57
- https://www.w3.org/TR/audio-eq-cookbook/
- https://www.w3.org/TR/webaudio-1.0/
