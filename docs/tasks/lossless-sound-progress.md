# Lossless sound progress

Partial framing only. WavPack lossless non-checksummed block fields and small or large metadata with canonical padding. MLP and TrueHD access unit directory, parity, optional 28-byte sync record and encoded substreams. Caller supplies count and already encoded bytes. No audio CRC verification, payload semantics, variable major sync extensions, PCM compression or reconstruction. The framing references do not specify enough entropy and prediction details. TTA and Shorten return explicit errors. The old TTA theory site serves unrelated content and the Cambridge Shorten report could not be retrieved.

Linux python3 tests/lossless-sound/run_tests.py and cargo clippy --example lossless_sound passed. Fixed bytes, truncation, inconsistent length, parity and unsupported formats checked. Deliberate metadata id and parity faults failed assertions. Full suite, program verifier, other platforms and external comparisons unrun.

https://www.wavpack.com/WavPack5FileFormat.pdf
https://wiki.multimedia.cx/index.php/Meridian_Lossless_Packing
https://wiki.multimedia.cx/index.php/TTA
https://wiki.multimedia.cx/index.php/Shorten
https://mi.eng.cam.ac.uk/reports/svr-ftp/auto-pdf/robinson_tr156.pdf
