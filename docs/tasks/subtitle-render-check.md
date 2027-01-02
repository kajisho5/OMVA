# Subtitle renderer review of #168

| ASS tag guide | Result | Gap |
| --- | --- | --- |
| Line-wide tags | Reject repeated fades or clips and mutually exclusive clip/iclip pairs, as already done for positions | Ambiguous overrides can render differently across tools. Rejection is a profile choice. |
| Drawing commands | Require a coordinate pair after m and an explicit initial l. Further line pairs may omit l. | Single polygon only, even-odd pixel centres |
| Timing and coverage | Test exclusive end, both fade ramps and exact clipping | No font rasterizer, complex path or independent ASS rendering suite |

The original silently selected the last conflicting clip and accepted polygons with missing commands. Two tests failed before repair. Three isolated tests and existing example passed. Twelve mutations detected across duplicate flags, line command and point count, polygon crossing, clip direction, inversion, fade slopes, exclusive end and alpha calculation. Added a diagonal through sample centres after reversing the crossing inequality survived axis-aligned tests.

Python seed 168, 512 masks with random rectangular clips or inverse clips, through 89x80 including odd and 1x1. All RGBA bytes agreed with NumPy, zero wrong or refused. Repeated clips, duplicate fades, truncated lists or repeated positions gave 2048 refusals with no false success, panic or 6 s timeout. No writer or public official raster oracle identified.

Mixed run 5.74 s, peak child RSS 20836 KiB. Check outline work before raster allocation. Avoid the per-pixel sweep mask when already fully highlighted. Maximum 4096-square blank mask yielded identical output, RSS 132180 to 115728 KiB, elapsed 660 to 564 ms, one run each.
