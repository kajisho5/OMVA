# Pixel filter review of #154

| Basis | Checked | Gap |
| --- | --- | --- |
| BT.709 Table 3 and full-range YUV | Use native Y for luma keys. Form RGB key weights before division. Preserve Y when removing saturation. | No transfer conversion or limited range |
| Color selection | Preserve chosen chroma, average neutral and retained codes over actual edge cells. Zero vibrance copies planes directly. | Other RGB operations still clip to gamut |
| P.910 Annex B, spatial and mask operations | Existing impulse, mask and primary example passed | Sobel L1 is a filter, not SI. No systematic expression or palette comparison |

Three regressions failed originally. In particular, a full-range YUV value outside the RGB gamut changed under a zero adjustment, and grey missed a closed single-level luma interval. Three isolated regressions and the original example passed. All twelve mutations detected across coefficients, selection endpoints, Y scaling, identity handling, midpoint, rounding, weights, selection direction and subsampling.

Python seed 154 generated 512 YUV444/422/420 files, 8–16 bits, odd and 1x1 through 99x91 bounds. All identity, monochrome and selective-color planes matched independent NumPy cell means. Zero wrong or refused. Four truncated inputs per file including empty produced 2048 refusals without false success, panic or 6 s timeout. No file writer or official output suite identified.

Mixed comparison 18.78 s, largest child 21300 KiB. A 32 Mi-sample neutral 420 plane at 8192 by 4096 remained exact. Monochrome elapsed time fell from 1.86 to 0.325 s, RSS 164784 to 164896 KiB in single runs. Gamut-clipped legacy output intentionally changes for the fixed cases.
