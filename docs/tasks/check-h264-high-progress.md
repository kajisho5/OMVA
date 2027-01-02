# Check of #266 at f8f9375

Independent Annex B checks only. Built the high-depth example in a detached checkout. No codec or shared changes.

Run cargo build --example h264_high_decode there, then H264_HIGH=/absolute/path/to/h264_high_decode python3 tests/check-h264-high/run_tests.py in this checkout. Linux, pinned FFmpeg 9.1.

* Constructed seven-picture signals with moving edges, separate component ramps and low bits at depths 8 and 10. Used two slices, key interval 5, CABAC on and off and QP 0, 13 and 37. Sizes were 50×38 4:2:0, 66×37 4:2:2 and 63×49 4:4:4.
* 32/36 streams returned all seven frames and matched the FFmpeg raw bytes. All eight successful QP 0 cases also matched the generator directly. All twelve QP 0 reference decodes matched the generator. Zero successful outputs differed.
* Four lossless CABAC cases, both depths of 4:2:0 and 4:2:2, reported a nonzero PCM alignment bit. The required syntax is zero under [H.264](https://www.itu.int/rec/T-REC-H.264-202606-I/en) §§7.3.5 and 7.4.5. The script prints these inputs. The bit position was not independently adjudicated in this check. Treat these as unresolved interoperability cases.
* Rejected 2,048 distinct damaged prefixes with a forbidden bit set in the SPS. Six deliberate output errors were detected against the known 10-bit signal, including a byte shift, short plane, frame rotation, reversed chroma bytes, flipped bits and reversed word endianness.
* Scope excludes 12/14-bit, separate planes, official conformance rerun, the length-prefixed API and other platforms. This check ran the external harness directly. The main checkout has no high-depth example.
