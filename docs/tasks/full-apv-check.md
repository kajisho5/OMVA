# Independent check of #239

[RFC 9924](https://www.rfc-editor.org/rfc/rfc9924.html) §§5.3.3, 5.3.6 and 5.3.9 require ignoring a PBU containing a nonzero reserved octet. The optional AU information copy previously rejected the whole unit or compared a reserved copy with the primary. Skip the opaque information unit while retaining length boundaries and checking ordinary group and frame copies. This change covers the supported single-primary layout.

The generated regression failed before the change. It verifies four reserved octet positions, the primary samples, metadata, remaining bytes and four real contradictions. All seven isolated Rust tests passed. Detected 7/7 planted errors in handling each reserved position, group and frame comparison, and metadata budget. The existing tests also ran 4096 modified units and every truncation of the fixture.

Ran tests/full-apv/run_tests.py with the isolated optimized example, overflow checks enabled. 56/56 byte-exact cross-decodes across seven profiles, including liboapv and OMVA inputs, FFmpeg 9.1 native decoding, cropped tiles, custom matrices and concatenation. Seed 239, 512 more generated units across the seven profiles, dimensions 16–94 by 8–81, random samples and QPs. All 512 decoded identically to FFmpeg. All 2048 truncations, signature, PBU length and group mutations were rejected without output, crash or timeout.

No full workspace Cargo run, exhaustive level and band timing, auxiliary frames or arbitrary future extensions checked. If a reserved primary is the only picture the API cannot return a decoded frame.
