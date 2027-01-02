# Geometry review of #157

| Geometry | Checked | Limit |
| --- | --- | --- |
| Inverse gnomonic projection and equirectangular grid | Normalize yaw before ray addition. Multiply longitude and latitude offsets by the grid size before dividing by the angular span. Check wrap at the seam and both poles. | No subpixel filtering or guarantee for every floating-point boundary |
| Variable-radius box | Clip horizontal and vertical spans. Replace only the entering and leaving columns. Copy focused rows. | Radius remains capped at 16 |
| Other warps and stereo | Original isolated example passed, including overflow and center orientation | No full calibration or stereo unpacker |

A six-column panorama returned column 0 at 240 degrees but column 1 at the equivalent -120 degrees. The meridian test failed before repair. Both focused tests passed. All twelve mutations detected after adding explicit seam crossing. Mutations covered longitude bias, latitude, yaw, pitch, angle divisor, wrapping, box rounding, removal, entry, area, radius and falloff.

Python seed 157, 512 planar RGB/444/422/420 inputs, 8–16 bits through 99x91, including 1x1. First-plane blurs matched independent integral images. 9 by 7 views matched independent NumPy ray calculations. 512 correct, 0 wrong, 0 refused. Four shortened files per case including empty gave 2048 refusals, no false success, panic or 6 s timeout. No writer or official raster suite identified. Maximum allocation and multiple projections not tested.

Mixed run 8.44 s, peak child RSS 22096 KiB. 512-square 16-bit miniature at radius 16 was byte-identical before and after optimization, 352 to 45 ms, 8320 KiB both, one local measurement each.
