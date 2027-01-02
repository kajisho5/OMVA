# Video progress

H.261 intra DC encode/decode of planar 8-bit QCIF and CIF with aligned MBA stuffing, fixed quantizer and ordered groups. Each 8x8 becomes its rounded mean clamped to 1..254. No inter, AC, spare extensions, rate control or arbitrary stuffing. Canonical Theora 3.2.1 identification packets and VC-2 parse units with offsets only. No Theora setup or frame codec, VC-2 wavelet coding or legacy Dirac prediction. The BBC Dirac link returned 404. These are partial implementations.

Linux python3 tests/theora-dirac-h261/run_tests.py and cargo clippy --example theora_dirac_h261 passed. Two block-constant patterns matched input byte for byte both locally and after ffmpeg 9.1 decoding. Mutated picture start and parse offsets triggered failures. Full suite, program verifier and other OSes untested.

https://www.itu.int/rec/T-REC-H.261-199303-I/en
https://www.theora.org/doc/Theora.pdf
https://www.rfc-editor.org/rfc/rfc8450
https://www.bbc.co.uk/rd/projects/dirac/dirac-spec-latest.pdf
