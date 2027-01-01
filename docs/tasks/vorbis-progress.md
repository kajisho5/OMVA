# Vorbis decoder progress

## Stage 1 — framing and probability model

Base main 60d1061. Sources: [Vorbis I, July 2020](https://xiph.org/vorbis/doc/Vorbis_I_spec.pdf) and [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533) §6. No other implementation source consulted. No official conformance set identified in the Xiph Vorbis documentation, release index or media index.

Implemented Ogg lacing, page CRC, chaining, least-significant-bit packing and Vorbis codebooks including sparse and ordered representations, both VQ lookups and the 2015 single-entry erratum. Five isolated tests passed. The generated framing check caught a CRC offset error (field begins at byte 22), now covered by a unit test. All 12 ffmpeg 9.1 generated Ogg streams parsed at 8/16/44.1/48 kHz and 1/2/6 channels. Audio synthesis not tested yet.

## Stage 2 — decoder setup

Implemented identification, comment framing, block sizes, codebook loading, floor 0 and 1 configuration, residue 0/1/2 cascades, submaps, coupling and mode checks (§§4–8). Cap the combined codebook entries and scalar lookup values at 4,194,304. Six isolated tests passed. All 12 generated streams parsed with expected channel counts, sample rates and block sizes (512/512, 512/1024 and 256/2048).

## Next

Reconstruct the floor and residue vectors, uncouple channels and synthesize PCM.
