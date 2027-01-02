# Independent check of #110

Tested 7565cce from a separate checkout. This PR targets main and supplies tests only. It does not register a codec in the shared library.

**2 of 12 complete RFC 8251 vectors passed RFC 6716 §6 at 48 kHz stereo.** Verified all 36 published SHA-1 values. The decoder checks the final range before emitting each packet. Used the standalone opus_compare test utility from the Xiph 1.5.2 distribution, without reading any external codec implementation. Both .dec alternatives gave the same decisions. No resets, alignment changes or omission of quiet samples. Packet indices start at zero.

| Vector | Full result | First obstruction or quality |
| --- | --- | --- |
| 01 | incomplete | packet 0, non-silent CELT, spectral decoding |
| 02 | failed | all 1185 packet ranges correct, both PCM comparisons fail, weighted error 0.801559 |
| 03 | pass | all 998 ranges correct, quality 32.9% |
| 04 | pass | all 1265 ranges correct, quality 70.6% |
| 05 | incomplete | packet 0, hybrid high-band synthesis |
| 06 | incomplete | packet 0, hybrid high-band synthesis |
| 07 | incomplete | packet 0, non-silent CELT, spectral decoding |
| 08 | incomplete | packet 4, redundant CELT after SILK |
| 09 | incomplete | packet 4, redundant CELT after SILK |
| 10 | incomplete | packet 34, CELT spectral or transition synthesis |
| 11 | incomplete | packet 0, non-silent CELT, spectral decoding |
| 12 | incomplete | packet 136, redundant CELT after SILK |

02 still requires PCM reconstruction or resampling work. The comparison alone cannot localize the error. The decoder leaves a partial PCM file on some errors. Discard it. No fabricated missing frames. RFC 6716 §4.3 refers to implementation-specific tables and operations for CELT. No attempt to infer them. Other rates, mono output conformance and cross-platform results remain unchecked.

Run from the #110 checkout, with CHECK pointing to this branch's tests/check-opus. Use [RFC 8251](https://www.rfc-editor.org/rfc/rfc8251.txt) and the linked newvectors archive.

```sh
cargo build --release --lib --example opus_decode --example opus_encode
rustc --edition 2021 --test "$CHECK/framing.rs" --extern omva=target/release/libomva.rlib -o /tmp/opus-framing
/tmp/opus-framing
python3 "$CHECK/vectors.py" target/release/examples/opus_decode "$COMPARE" "$VECTORS" "$RFC8251"
python3 tests/opus/run_tests.py
```

The output includes failed and incomplete vectors. Rejected 2048 invalid packets without samples or crashes. All 18 isolated Opus tests and the repository FFmpeg 9.1 interoperability suite passed. Six of seven seeded faults were detected by existing tests (configuration, stereo bit, long VBR multiplier, padding continuation, duration cap and frame size). Changing the 20 ms SILK duration by one sample escaped. The new all-configuration test caught it and passed on the unmodified library.
