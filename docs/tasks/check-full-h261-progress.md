# Check of #276 at 5891032

**Reproduced a silent acceptance of invalid still picture timing.** [ITU-T H.261 (03/1993)](https://www.itu.int/rec/T-REC-H.261-199303-I/en), Annex D.3 requires the three high TR bits to be zero when HI_RES is zero. The five-bit value 4 is invalid in that mode. Starting with a QCIF packet at TR zero, clear bit 2 in byte 3 and set bit 1 in byte 2 (zero based). Decoder::decode returns a picture with tr=4 and still=true. The separate assembly interface has another guard. No program changes here.

Run python3 tests/check-full-h261/run_tests.py strict to reproduce the failed assertion. The same command without strict prints the observation and runs the other checks. It extracts the pinned H.261 files and math module, with local error constructors, using git and rustc.

* Verified Figure D.1 sampling directly in the four decoded parts, independently of assembly. Distinct Y, Cb, Cr and phase levels. Both 352×288 and 704×576 stills reassembled within one level.
* Two motion sequences with known planes matched exactly, including TR 30, 31, 0, 1, 1, 3. Rejected 2,048 different damaged start codes.
* Detected six compiled mutations to row parity, column parity, component offset, HI_RES, temporal index and reassembled sample bits.
* Linux only. Did not retest bitrate control, arbitrary moving images, external decoder agreement or channel framing in this check.
