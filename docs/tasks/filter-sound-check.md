# Independent review of #132

| Requirement | Result and gaps |
|---|---|
| W3C Audio EQ Cookbook | Checked low/high pass, peak and both shelf signs and Q. Added frequency error check beyond Nyquist. No exhaustive stability proof. |
| Gate and compressor | Initial closed gain was zero regardless of reduction, attenuating even at 0 dB. Start at the configured floor and reuse it. Checked ratio and linked detection. |
| Fade, delay and crossfade | Reached 0 instead of 1 after a gain of 1e20. Preserve final gain and avoid subtraction overflow for opposite signs. One frame keeps the initial gain. Reserve the exact overlap result length. |
| Routing | Checked equal-power pan, centre coefficient, LFE omission, 7.1 side/back convention and split/join. No listening test or complete official suite. |

Sources: https://www.w3.org/TR/audio-eq-cookbook/ and the amplitude
ratio 10^(-reduction/20). New tests failed before repair. Six module
tests and the Python verify function passed using isolated Rust builds
with an error stub. Tests caught 12/12 faults after adding the frequency
diagnostic assertion: gate startup, endpoint, shelf sign, ratio, rear
channel, mix sign, delay offset, pan, crossfade, frequency bound, gate
range and split index.

Python seed 132, interleaved f64le, 8–192 kHz, 1–8 channels, 1–128 frames,
silence, ±1 and random samples: 512 exact fades or split/join results,
0 wrong, 0 refused. 2049 empty, partial-word or nonfinite files all
returned errors with no output, panic or timeout. FFmpeg and Python
struct decoded the same output samples. A maximum 32 Mi-sample 8-channel
fade took 7.02 s under load. Peak child RSS was 1049532 KiB. The example
still holds whole file buffers. No full cargo test, clippy, pinned
check.py or cross-platform run.

Releasing raw input bytes after parsing and input samples before packing
reduced maximum-block RSS to 525364 KiB. The repeat took 3.09 s under
different load. cmp confirmed bit-exact silent output. The example
verification script passed again.
