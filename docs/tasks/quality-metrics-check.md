# Quality metrics review of #144

| Reference | Result | Limit |
| --- | --- | --- |
| ITU-T P.910 (10/2023) §7.8, B.1 | Sobel interior and population SD of differences agree in native PQ units | No transfer conversion or sequence aggregation |
| Wang et al. equations 13–17 | Normalized Gaussian 11 by 11, sigma 1.5, complete windows | No multiscale metric |
| Scalar Gaussian channel capacity | Compensate rounding of 1 + signal/noise for both logarithms | Single region only, XPSNR remains unsupported |
| Pearson, PSNR and PCM power | Checked against moments, silence, single full-scale sample and eight full-scale samples | No channel layout or file writer in this API |

A single unit impulse in a 1024-square plane compared with itself at noise variance 1e10 returned None before repair. The ratio now gives 1, and doubling amplitude approaches 4. Tests failed before the change. The corrected logarithm can also change low digits of ordinary VIF values.

512 Python-generated pairs of raw planes, seed 144, 11–39 wide by 11–32 high, 8–16 bits. Six metrics per pair agreed with NumPy formulas (relative tolerance 1e-10, absolute 1e-11), zero wrong or refused. Four randomly filled short files per pair including repeated empty inputs led to 2048 refusals, no success, panic or 5 s timeout. No official preprocessed score corpus identified. No full-scale 16-bit video or color transfer validation. Two new unit tests pass. All 12 changes to gain, low signal, Gaussian weight or width, two stabilizers, Sobel, TI sign, correlation, PCM peak and depth checks detected after adding a horizontal edge.

22.44 s mixed run, 28436 KiB peak child RSS including the Python comparison environment. Cache 121 normalized weights on stack per call. SSIM output unchanged on a 512-square 16-bit pair. Median user CPU across ten alternating runs of six metrics moved from 92 to 87 ms.
