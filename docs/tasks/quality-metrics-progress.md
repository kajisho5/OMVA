# Quality metrics

Implemented native-grid plane validation, PSNR, mean window SSIM, Pearson correlation,
P.910 SI/TI on already prepared PQ luma, signed PCM16 SDR and PSNR, and frame
MD5, CRC-32 and SHA-256. The scalar VIF region API uses one Gaussian channel
with caller-provided visual noise. It does not pool scales or wavelet bands.
XPSNR returns unsupported until the normative weighting can be checked.

Run python3 tests/quality-metrics/run_tests.py. Known signals and padding boundary
hash checks passed on Linux. Mutations to the Sobel centre weight, audio peak
and SSIM stabilizer were detected. Cross-platform byte identity is unverified.
