# Media checks review of #152

| Basis | Result | Gap |
| --- | --- | --- |
| BT.709 Table 3 | Accumulate luma in ten-thousandths of a code, then normalize. All 256 neutral codes now equal their thresholds. | Full-range matrix only |
| Mean absolute scene change | Cross-multiply peaks for different depths and sum absolute differences in u128 before division | Final division remains floating point |
| WCAG general flashes | Existing uniform-field and bright-field examples passed | No local, red or sliding-window assessment, no safety verdict |
| PCM levels | Existing impulse and track-gain example passed | No independent BS.1770 conformance run |

Two regressions failed before repair. Grey code 9 was marked active at its own threshold. A uniform three-code change could cross its own threshold just by repeating the pixel 13 times. Isolated tests and the original example passed. Twelve mutations caught after adding both comparison directions and a near-threshold YUV case. Mutated four weights, both comparisons, both crop bounds, normalization, both cross-products and absolute subtraction.

Python seed 152 generated 512 RGB and 420/422/444 planar files with 8–16 bits and randomized thresholds, including 1x1 and odd dimensions. NumPy integer reference agreed on every box and cut, 0 wrong or refused. Four shortened files per input including empty led to 2048 refusals, no false success, panic or 6 s timeout. Mixed run 4.64 s, peak child RSS 21120 KiB. No per-pixel allocation added. No file writer here or official corpus identified for these heuristics. Large-grid speed, full audio range and platform parity remain unverified.
