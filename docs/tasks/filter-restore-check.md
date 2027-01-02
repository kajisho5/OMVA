# Restoration review of #159

| Reference | Result | Limit |
| --- | --- | --- |
| He et al., Guided Image Filtering, equations 5–8 | Scale covariance and variance before division. Average predictions using 36 as the common multiple of clipped window sizes. | Radius one only, arbitrary floating-point ties not guaranteed |
| BM3D paper, Haar and DCT | Original isolated example passed flat planes, checkerboard, impulse and identity | Paired 2x2 configuration only, no published benchmark reproduction |
| Motion, field and temporal operations | Original translation, field, mean and median examples passed | Not covered by the randomized guide comparison |

With a constant guide a clipped boundary pixel averaged to 313/2. The original rounded 156.49999999999997 to 156 instead of 157. Regression failed before repair. Three focused tests passed. Twelve changes to moments, regularization, common denominator, row reuse, both halos, strip start and input checks detected after adding a vertical pulse to distinguish overwritten cache rows.

Python seed 159 generated 512 RGB/420/422/444 raw inputs at 8–16 bits through 99x91, including 1x1 and odd dimensions. First plane used with its reverse as guide and random epsilon. All 512 agreed exactly with NumPy extended-precision box moments, zero wrong or refused. Four truncated cases per file including empty yielded 2048 refusals without false success, panic or 6 s timeout. No file writer or official output corpus identified. Maximum plane size untested.

6.95 s mixed run, peak child RSS 22828 KiB. Cache three rows of fitted moments in 512-column strips with halos (49344 bytes). On a 512-square 16-bit self-guide with epsilon 1e-8, output stayed byte-identical, elapsed time 95.5 to 28.1 ms and RSS 8448 to 8320 KiB, single runs.
