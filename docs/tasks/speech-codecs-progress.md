# Speech codecs progress

PCM encode and decode for SBC mono 16 kHz, SNR, four bands, sixteen blocks, bitpool 64. Other formats are transport only. GSM full rate, G.728 and G.729 speech parameters, G.723.1 octets, iLBC and length-delimited LC3 wire bits, canonical AMR-NB and AMR-WB storage speech bits. No speech synthesis or analysis for those eight, no parameter semantics validation, concealment, SID variants beyond G.723.1 and AMR-NB, or general SBC allocation. Full normative speech codebooks and procedures have not been verified. Keep this draft partial.

Linux python3 tests/speech-codecs/run_tests.py and cargo clippy --example speech_codecs passed. Silence, delayed impulse, damaged CRC, fixed bit patterns, lengths and truncation checked. Temporary GSM signature and synthesis sign changes failed assertions. Reference ffmpeg 9.1 decoded the SBC impulse with peak 16001 at sample 77. No full suite, program verifier or other OS run.

Sources include the A2DP section 12 equations, normative flow diagrams and Table 12.23. Text searches also surfaced snippets of in-spec pseudocode. No accompanying implementation files used.

https://www.bluetooth.org/docman/handlers/downloaddoc.ashx?doc_id=457083
https://www.bluetooth.org/DocMan/handlers/DownloadDoc.ashx?doc_id=502107
https://www.rfc-editor.org/rfc/rfc3551
https://www.rfc-editor.org/rfc/rfc3952
https://www.rfc-editor.org/rfc/rfc4867
https://www.etsi.org/deliver/etsi_ts/126200_126299/126201/17.00.00_60/ts_126201v170000p.pdf
