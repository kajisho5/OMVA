# MXF review of #141

| Provision | Checked | Gap |
| --- | --- | --- |
| ST 377-1:2019 Table 4, §§7.2–7.3 | Status 1–4, reserved byte zero, body SID required for recognized essence | No validation of every metadata set or unrecognized essence |
| §§6.2.7, 7.4.1–2 and Table 8 | Footer closed (2 or 4), self-pointer, BodyOffset and BodySID zero, no picture/sound after footer | No run-in or specialized footerless pattern |
| §7.1, RIP | Keep existing partition linkage and optional RIP checks, reject recognized essence inside minimum header/index span | Filler and full index semantics remain unchecked |
| ST 382 §6.3 | 48 kHz clip-wrapped PCM, 16/24 bits, one through eight channels | No new video authoring or arbitrary sample rates |

Before the fix even status 0 was accepted. A caller could supply an open footer, remove its self-pointer, or append essence there. The regression failed on the original. Five isolated tests and pinned verification passed after repair. All 12 mutations detected across key bounds, reserved field, both open statuses, self-pointer, body offset, both SID checks, BER shift and indefinite form, RIP offset.

Seed 141. 512 FFmpeg OP-Atom files with random mono PCM, 1–5 complete 25 Hz edit units. All 512 remuxes byte identical. Another 512 new writes across both patterns decoded exactly with FFmpeg, zero wrong or rejected. MediaInfo identified PCM in 20, a metadata-only second check. Invalid partition status, reserved byte, RIP size or UL led to 2048 refusals, no false success, panic or 10 s timeout. No official public test collection identified. The standalone tests include empty, incomplete and partial timecode frames. Maximum file size not exercised.

Mixed subprocess run 98.01 s, largest child RSS 31576 KiB. The reader retains one BodySID and checks fields during the existing pass without allocating another list or copying essence.
