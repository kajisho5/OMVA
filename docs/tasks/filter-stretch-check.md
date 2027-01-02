# Independent review of #134

| Requirement | Result and limits |
|---|---|
| WSOLA and pitch | 40 ms requires ceil(rate/25) frames. Four truncated hops accepted short clips at 8001, 11025, 22050 and 44101 Hz. Both paths now enforce the actual duration. |
| DCT suppression | Checked sine-window overlap and cosine normalization. Zero strength used to introduce numerical noise. Return the validated input exactly and skip both transforms. |
| Linked gain | Checked peak, floor and exponential release. No listening test, transient assessment or exhaustive official suite. |

Sources: #134's documented duration, overlap arithmetic and
https://www.dsprelated.com/freebooks/pasp/Windowed_Sinc_Interpolation.html.
Both regressions failed on the previous module. Six focused tests passed.
Isolated rustc tests detected 12/12 injected faults after adding a
nonperiodic ramp for a missed time-direction error. The others changed
duration, bypass, output speed, inverse pitch, sample time, variance,
gain, floor, release, synthesis gain and minimum speed.

Python seed 132 generated 512 f64le files, 8–192 kHz, 1–8 channels,
1–128 frames, silence, ±1 and random amplitudes. All matched independent
gain calculations within 1e-11 or unity pitch exactly. 0 wrong, 0 refused.
The existing verify function also passed for nonunity settings.
2049 empty, incomplete or nonfinite files yielded errors with no output,
panic or timeout. FFmpeg and Python struct read the same output samples.
Releasing obsolete buffers kept the maximum silent 32 Mi-sample unity
tempo run at 525372 KiB peak child RSS, 2.86 s.
Linux isolated optimized example with error stub and overflow checks.
No full cargo test, clippy, pinned check.py or cross-platform result.
