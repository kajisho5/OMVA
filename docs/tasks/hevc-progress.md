# HEVC decoder progress

Branch `codex/hevc-decoder`. Source for the codec is Rec. ITU-T H.265 (01/2026). Keep the standard and all conformance files outside the repository.

## Stage 1 complete

- Annex B and §7.4.2.4.4 access units, base-layer NAL and RBSP syntax, VPS, SPS, PPS, slice headers, short- and long-term reference sets, picture order counts, reference marking and output scheduling (C.5.2).
- A temporary test driver called `access_units`, `Decoder::prepare` and `Buffer::flush` on the ITU conformance streams. All 147 HEVC_v1 output counts matched. There were 9,258 coded pictures, 9,203 scheduled outputs and 6,197 decoded picture hash SEI messages. Counts came from CI ffprobe 9.1 with `-count_frames`, except for TSUNEQBD_A_MAIN10_Technicolor_2 (8, unequal depths) and VPSSPSPPS_A_MainConcept_1 (6, parameter sets in arbitrary order), where the archive descriptions supplied the counts.
- All 49 RExt streams also passed header parsing and scheduling, with 1,034 scheduled outputs. Their counts have not been independently verified.
- The unit tests exercise POC wrap, predicted reference sets, bumping, access unit boundaries, suffix hash parsing, and CRA after EOS. EOS leaves pending outputs in the buffer until the next IRAP or the final flush.
- No pixel comparisons yet. A picture passed to the public decoder returns an unsupported error until reconstruction is available. No synthetic planes are returned.

## Next

Stage 2. Retain the parameters needed for reconstruction, implement CABAC and intra coding, then compare unfiltered intra pictures. Check decoded picture hashes on the full coded planes before cropping. Inter prediction, filters, slice and tile boundaries, Main 10, range extensions, damaged streams and timing remain ahead.
