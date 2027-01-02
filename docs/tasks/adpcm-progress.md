# ADPCM progress

Mono IMA WAV, QuickTime ima4, OKI VOX (native 12-bit), MS ADPCM (standard coefficients, predictor zero on encode) and CD-XA 4-bit filter-zero groups. No stereo, custom tables, XA predictive modes or sector resampling. Yamaha returns unsupported because the linked YM2608 manual returned HTTP 503 and rounding rules remain unverified.

Linux python3 tests/adpcm/run_tests.py and cargo clippy --example adpcm passed. The first ramp run exposed ima4 predictor truncation, fixed by nearest representable initialization. Independent nibble vectors and invalid headers checked. Temporary IMA bias and OKI ordering faults failed assertions. Full suite, program verifier, other OSes and reference comparisons unrun.

Public format descriptions and numerical tables

ima https://wiki.multimedia.cx/index.php/IMA_ADPCM
qtima https://wiki.multimedia.cx/index.php/Apple_QuickTime_IMA_ADPCM
msad https://wiki.multimedia.cx/index.php/Microsoft_ADPCM
yam https://wiki.multimedia.cx/index.php/Yamaha_ADPCM
oki https://wiki.multimedia.cx/index.php/Dialogic_IMA_ADPCM
xa https://psx-spx.consoledev.net/cdromformat/
imaW https://wiki.multimedia.cx/index.php/Microsoft_IMA_ADPCM
