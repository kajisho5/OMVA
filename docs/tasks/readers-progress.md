# Readers for OMVA movies

Merged the six checked branches on main 11a5886. The new adapters are avi_file, flv_file, ogg_file, mpeg_ps_file, mxf_file and pcm_files_file. Each exports is_<format>(&source) and read(input) returning the virtual movie Input and Foreign. No program wiring. Existing shared files are untouched except the module exports.

- Use `cargo run --example readers -- ogg FILE` with avi, flv, ogg, mpeg_ps, mxf or pcm_files. The output has a movie header, track clocks and edits, then a header and exactly the stated number of bytes per packet.
- The readers keep offsets, stored clocks, packet tables and configuration data. Media remains in the input or in a view over original file ranges. Header and index bounds apply independently of file length. There is no 512 MiB file cut-off in these adapters. The material branches' separate in-memory convenience APIs remain separate.
- AVI walks RIFF and AVIX in physical order and checks index targets. FLV uses the recorded tag times, AVC composition offsets and explicit audio gaps. MPEG-PS reconstructs audio frames and MPEG pictures across PES boundaries, including MPEG-1 packs and MPEG-2 private AC-3. MXF follows material-to-source relationships and indexes for local OP1a and OP-Atom.
- Ogg separates serials and keeps each chained link on its own timeline after its predecessor. This permits clock and codec changes. Packet timing uses Opus TOC, FLAC headers and Vorbis modes. PCM includes AIFF/AIFC, CAF, AU and RF64/BW64 with 64-bit extents. Title, language and omitted information are recorded where the mapping carries them.

## Verification on Linux

- `cargo test` passed 795 tests, `cargo test --examples` passed five. `cargo clippy` and `cargo clippy --examples` were clean. `python3 .claude/skills/verify/check.py readers` passed 1/1.
- Generated 20 variants each with FFmpeg n9.1. Compared every packet's payload via SHA-256, packet counts, available PTS, DTS and duration fields with ffprobe, accounting for movie edits. PCM is grouped at whole-frame boundaries. Uncompressed files have no physical packet size.

| Family | Files | Packets |
|---|---:|---:|
| AVI | 20 | 415 |
| FLV | 20 | 435 |
| MPEG-PS (MPEG-1 and VOB) | 20 | 384 |
| MXF | 20 | 242 |
| Ogg (including multiplexes) | 20 | 372 |
| AIFF | 20 | 272 |
| AIFC | 20 | 588 |
| CAF | 20 | 647 |
| AU | 20 | 104 |
| RF64 | 20 | 104 |

- All 3,563 packet payloads, counts and stated PTS matched. Corrected a 1 ms FLV drift found by these checks. Also tested missing and damaged AVI indexes, multi-page Ogg headers, a two-audio link followed by a different codec, OMVA-generated MXF clips and synthetic RF64 and BW64 inputs carrying 8 GiB apiece. The latter test refuses reads in the audio body and any read over 48 bytes from the source.
- 2,400 seeded truncations, header overwrites and bit flips. 1,116 errors, 1,284 still structurally readable. No panic or timeout. The readers do not decode every payload to establish its acoustic or visual integrity.
- Six deliberate defects in disposable copies were caught on the first affected packet. Shortened AVI size, increased FLV composition shift, advanced MPEG start, moved MXF offsets, ignored Opus pre-skip and enlarged AIFF blocks.

## Differences from ffprobe

- In AVI with a zero-byte repeat, OMVA holds the preceding picture to the next dated picture. ffprobe gives the original one-tick duration and a hole in the timestamps. See the AVI stream header dwScale and dwRate and the OpenDML description of dropped frames. The check requires the exact next DTS.
- FLV Annex E.4.1 gives tag timestamps in milliseconds. Differences of successive timestamps need not be the truncated nominal frame duration. We preserve the timestamps and bound the difference to 1 ms, retaining the last audio frame's native length.
- MXF without reordering has zero decoder lead. ffprobe applies one tick of lead to MPEG-2 even there. ST 377-1:2019 Table 28 and ST 381-1:2005 Annex A.2 Table A.1 define temporal offsets in the index, without an absolute first DTS. The check requires identical presentation dates and only accepts that exact lead for unshifted MPEG-2.
- Opus end trim is a movie edit. The final packet retains its coded duration. ffprobe shortens its last duration. The test compares the played endpoint as specified by RFC 7845 section 4.4.

## Limits of verification

The MPEG-1 packet tests use the Philips description, the ISO preview and the shared field definitions in H.222.0 section 2.4.3.8 and Table 2-21. The full ISO 11172-1 syntax tables were inaccessible. The MPEG-1 SCR prefix and the no-timestamp byte were exercised with generated material, without separate verification against the full tables.

The Wave64 whitepaper linked below could not be retrieved. The public GUID list alone did not establish inclusive chunk lengths or alignment, so that signature produces a reasoned error. BW64 used a synthetic extent because the pinned muxer emits RF64. The suite covers self-contained files, not external MXF essence or arbitrary edit programs, encrypted tags, changes of decoder configuration within a track or every legacy codec. Not run on macOS or Windows.

## Sources

- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/Docs/riffmci.pdf
- https://www.rfc-editor.org/rfc/rfc6716.txt (section 3)
- https://www.icdia.co.uk/docs/cdi_may94_r2.pdf (IX.4.3.1 and IX.5.3.1)
- https://www.icdia.co.uk/cdprosupport/encoding/pink/mpeg_bytes.htm
- https://www.etsi.org/deliver/etsi_ts/102300_102399/102366/01.04.01_60/ts_102366v010401p.pdf
- https://pub.smpte.org/doc/st381-1/20050215-pub/st0381-1-2005_stable2011.pdf
- https://developer.apple.com/library/archive/documentation/MusicAudio/Reference/CAFSpec/CAF_spec/CAF_spec.html
- https://dvd.sourceforge.net/dvdinfo/mpeghdrs.html
- https://dvd.sourceforge.net/dvdinfo/packhdr.html
- https://dvd.sourceforge.net/dvdinfo/pes-hdr.html
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avimainheader
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avioldindex
- https://learn.microsoft.com/en-us/previous-versions/windows/desktop/api/aviriff/ns-aviriff-avistreamheader
- https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader
- https://learn.microsoft.com/en-us/windows/win32/directshow/avi-riff-file-reference
- https://pub.smpte.org/doc/st330/20220228-pub/st330-2022.pdf
- https://pub.smpte.org/doc/st377-1/20191128-pub/st377-1-2019.pdf
- https://pub.smpte.org/doc/st378/20040922-pub/st0378-2004_stable2010.pdf
- https://pub.smpte.org/doc/st379-1/20090721-pub/st0379-1-2009_stable2015.pdf
- https://pub.smpte.org/doc/st382/20220608-pub/st382-2023.pdf
- https://pub.smpte.org/doc/st390/20110331-pub/st0390-2011_stable2016.pdf
- https://registry.smpte-ra.org/view/published/Elements.xml
- https://registry.smpte-ra.org/view/published/Essence.xml
- https://registry.smpte-ra.org/view/published/Groups.xml
- https://registry.smpte-ra.org/view/published/Labels.xml
- https://registry.smpte-ra.org/view/published/Types.xml
- https://tech.ebu.ch/files/live/sites/tech/files/shared/tech/tech3306v1_1.pdf
- https://veovera.org/docs/legacy/video-file-format-v10-1-spec.pdf
- https://wiki.multimedia.cx/index.php/Sony_Wave64
- https://www.alexander-noe.com/video/documentation/avi.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.2088-2-202511-I!!PDF-E.pdf
- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.222.0-202106-S!!PDF-E&type=items
- https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-X.690-202102-I!!PDF-E&type=items
- https://www.jmcgowan.com/odmlff2.pdf
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/AIFF.html
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/Docs/AIFF-C.9.26.91.pdf
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AU/AU.html
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/WAVE.html
- https://www.rfc-editor.org/rfc/rfc3533.txt
- https://www.rfc-editor.org/rfc/rfc4539.txt
- https://www.rfc-editor.org/rfc/rfc6597.txt
- https://www.rfc-editor.org/rfc/rfc7845.txt
- https://www.rfc-editor.org/rfc/rfc9562.txt
- https://www.rfc-editor.org/rfc/rfc9639.txt
- https://www.vcs.de/fileadmin/user_upload/MBS/PDF/Whitepaper/Informations_about_Sony_Wave64.pdf
- https://xiph.org/vorbis/doc/Vorbis_I_spec.html
- https://webstore.ansi.org/preview-pages/ISO/preview_ISO+IEC+11172-1-1993.pdf
