# Independent adapter check of #230

| Reference | Result and limits |
| --- | --- |
| EBU Tech 3306 v1.1 and BS.2088-2 | A non-sentinel 32-bit size takes precedence. Fixed both container and data size selection. Retained fact precedence. |
| WAVEFORMATEX cbSize | Reject extension lengths crossing the fmt boundary, including 17-byte headers. Read at most 40 bytes for the format. |
| AVI stream time base and FLV Annex E | Checked held picture times and millisecond tag intervals. |
| MPEG-PS, MXF ST 377-1 and ST 381-1 | Checked packet contents and presentation times. Some MXF decoder leads differ by one tick. No external essence validation. |
| RFC 7845 §4.4 | Checked played endpoint after Opus trimming. |
| AIFF, AIFC, CAF, AU | Compared whole PCM packets. No exhaustive metadata or exotic compression test. |

Both regression tests failed before repair and passed afterwards. The first mutation pass missed alignment with a consistent byte rate and ignored RF64 frame counts. Added tests for both. All 11 mutations detected on rerun.

Seed 230 sampled 52 settings without replacement in each of ten families using the PR generator and FFmpeg 9.1. All 520 accepted with 9,827 packet payloads and presentation times matching ffprobe. No wrong or rejected files under the timing rules above. Duration or DTS exceptions in 16 AVI, 34 FLV, 19 MXF and 24 Ogg files. All 2,080 signature and early truncation cases rejected. Combined elapsed time 83.15 s and maximum child RSS 36,972 KiB including reference programs.

Another 520 Python RF64 inputs, 1–8 channels, 1/3/101/4097 frames at 8–96 kHz, checked by concatenating the returned payloads. All exact. All 2,080 damaged RIFF size, data size, frame count or byte rate fields rejected. No crashes or 10 s damage timeouts. No new allocations on the valid path. No writer, no common official adapter suite identified. Maximum file extents and compressed payload integrity remain unverified here.
