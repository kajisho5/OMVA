# HLS and DASH progress

Canonical HLS v7 media playlist with one map, static single-video MPD with numbered segments, integer sync boundary selection and single-track fMP4 assembly. Takes complete mfhd, tfhd and tfdt boxes from the caller and builds moof, traf, trun and mdat with relative sample offset, sizes and durations. Header contents, defaults, encoded data and CMAF profile compliance remain caller responsibilities. Full CMAF and ISO box definitions not verified. No initialization writer, B-frame offsets, encryption, live updates, arbitrary XML, master playlists or URI fetching.

Linux python3 tests/hls-dash/run_tests.py and cargo clippy --example hls_dash passed. Literal offsets, rounding, unsafe path rejection, manifest round trips and sync boundaries checked. Temporary offset and boundary comparison changes failed assertions. No full suite, program verifier, player, CMAF validator or other OS run.

https://www.rfc-editor.org/rfc/rfc8216
https://dashif.org/docs/DASH-IF-IOP-v4.3.pdf
https://www.w3.org/TR/mse-byte-stream-format-isobmff/
https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-sstr/
