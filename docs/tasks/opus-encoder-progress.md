# Packet encoder

**Incomplete.** From main e7df6cc with the decoder continuation #267. New PacketEncoder and opus_packet example. Only the Opus module, examples, tests and progress notes change. No program integration.

* 8/12/16 kHz signed mono or stereo PCM. SILK mid/side using the zero predictor pair, 10 or 20 ms individual frames, 40 or 60 ms via packet aggregation. The final range is checked on decode.
* CBR uses a fractional byte clock and Opus padding. Variable sizes are capped by the requested rate per packet. Search candidate gains using actual encoded lengths. The 6–510 kbps parameter range is accepted but low budgets can fail explicitly. No claim that padding increases quality. At 6 kbps the test fits a 20 ms narrowband silence packet, at 510 kbps it checks a sequence of 2.5 ms stereo silent packets.
* The automatic selector uses first-difference energy as a heuristic. SILK speech and silent CELT work. Non-silent CELT including 2.5/5 ms and hybrid return unsupported. As in #267, RFC 6716 §§4.3.2.1, 4.3.4.1 and 4.3.4.4 do not give the complete integer energy model or the pulse and split quantizers. No guesses or external implementation code. No FEC, music quality score or 48 kHz PCM input.

## Measurements

Ran tests/opus-encoder/run_tests.py with isolated optimized example builds and pinned FFmpeg 9.1 libopus. One second of 16 kHz synthesized sweeps plus fixed tones, independent channels, 20 ms CBR. Compared with the original formula sampled at 48 kHz. Remove the specified 37-sample WB delay for our encoder. Ogg pre-skip handles libopus encoding. No fitted shifts. Values are waveform SNR in dB, not perceptual scores. A/B denotes encoder/decoder.

|Channels|kbps|OMVA/OMVA|OMVA/libopus|libopus/libopus audio|Between decodes of OMVA|libopus/libopus voip|
|---:|---:|---:|---:|---:|---:|---:|
|1|64|45.42|43.94|39.06|44.82|13.05|
|1|96|56.02|47.49|39.02|47.37|13.06|
|1|128|63.27|47.78|39.67|47.66|13.06|
|2|64|28.05|27.96|32.72|31.39|14.10|
|2|96|37.84|37.58|37.31|39.72|14.11|
|2|128|43.47|42.38|39.56|43.37|14.12|

The decoders do not give identical samples. The initial libopus voip baseline itself scored below 18 dB on the generated signal. Reported it separately and also measured the audio application. This comparison does not establish performance on recorded voices or music.

## Tests and sources

Isolated rustc --test passed 26 Opus tests. Rejected 2,048 malformed interleaved PCM lengths and checked that the next valid packet did not change. Planted side sign, fractional carry, extended length, padding, bit rate limit, frame duration and stereo weight errors. The last escaped the waveform bound, so the test now decodes and checks the actual Table 7 weights. All seven were caught on rerun.

* https://www.rfc-editor.org/rfc/rfc6716 §§2.1, 3, 4.2.3–4.2.9, 5
* https://www.rfc-editor.org/rfc/rfc8251
* https://www.rfc-editor.org/rfc/rfc3533 and https://www.rfc-editor.org/rfc/rfc7845
* https://ffmpeg.org/ffmpeg-codecs.html#libopus-1

Linux repository checks passed. Initial cargo test ran 1,019 tests, cargo clippy reported no warnings, and python3 .claude/skills/verify/check.py opus-encoder passed with the added tests and both examples.
