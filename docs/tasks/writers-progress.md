# Movie writers

Merged the seven checked branches on 11a5886. The new writers take an OMVA Movie and an empty seekable output. The caller owns the destination and commits it after success. No program wiring or changes in src/mux, src/movie.rs, src/sound.rs or the existing program files.

- `cargo run --example writers -- write FORMAT INPUT OUTPUT` creates a new file. The companion `check` command reads small generated outputs using the material branches' parsers. The format names are avi, flv, ogg, ps, ts, op1a, opatom, aiff, aifc, caf, au, rf64 and bw64.
- Interleave tracks by rational decode time, mapping a leading empty edit and media offset. Preserve encoded preroll. Use file-backed reads, bounded packets and direct writes. AVI and MXF retain index records. Reject general edit programs, description changes and representations the destination cannot state.
- OpenDML AVI retains codec private data, Enhanced FLV carries HEVC and AC-3, and PS/TS use start codes and ADTS. TS sets a CBR from peak demand, writes PSI, PCR and continuity counters, and handles wrap. PS uses a stream map and DVD-style private audio. MXF has OP1a content packages or a single OP-Atom track with temporal indexes. Ogg uses per-serial lacing, CRCs, codec clocks and granules. PCM has direct chunk headers and byte-order and bias conversion.

## Results on Linux

- `cargo test` passed 798 tests in both runs. `cargo test --examples` passed four. `cargo clippy` and `cargo clippy --examples` finished without warnings. `python3 .claude/skills/verify/check.py writers` passed 1/1. After finding the additional AIFC width issue during the second full run, the revised writer passed Clippy, examples, the 107-case script and check.py.
- For each movie case, wrote a fresh output, reopened it with OMVA and read packets with ffprobe n9.1. Checked bytes and timestamps against the input, including composition offsets, and compared decoded pictures. Stripped only the specified framing for access unit comparisons. The HEVC prefix SEI inserted at sync is checked against the input configuration. Checked reblocked PCM by sample clock and decoded bytes.

| Output | Cases | Inputs |
|---|---:|---|
| AVI, FLV, PS, TS, MXF OP1a | 55 | 11 each. H.264 and HEVC with B pictures alone and each with AAC, AC-3 and PCM. Also each audio track alone. |
| MXF OP-Atom | 5 | Each of those codecs alone |
| Ogg | 3 | Opus, FLAC and Vorbis |
| AIFF, AIFC, CAF, AU, RF64 and BW64 | 6 | Stereo signed PCM |
| Additional OP1a clocks | 4 | H.264 and HEVC each with AAC at 375/16 fps and AC-3 at 125/4 fps. Every PTS and DTS checked directly. |
| Additional PCM representations | 34 | s16be, s24le, s24be, s32le, f32le, f64le in each applicable container |

- Wrote the first 69 cases twice on Linux. Each pair of complete files was identical.
- Found a byte-order mismatch in AIFC with little-endian 24- and 32-bit integers. Use uncompressed big-endian packing for those widths. The extra 34 cases compare every sample after converting back to the source representation.
- 2,400 seeded truncations, metadata overwrites and data bit flips. 1,331 errors. A second run with 2,048 mutations confined to mdat reached the writer every time and returned 389 errors. Accepted mutations include valid media with changed payloads. No panic or timeout.
- Six faults in disposable copies failed the checks. Flipped an AVI payload byte, delayed FLV by two milliseconds, shifted a PS timestamp one tick, zeroed the MXF sound position fractions, inverted a bit of the Ogg CRC and reversed AIFF byte order.

## Container clocks and interoperability

- AVI stream headers give a start in whole stream units. Round to the nearest unit from the first decode time. There is no separate picture PTS field. Check the decode grid and decoded display order. FLV uses milliseconds from the earliest negative decode time. Its legacy PCM fixture uses 44.1 kHz. MPEG timestamps retain 90 kHz units with a wrapping system clock before the first packet.
- FFmpeg n9.1 does not identify the ST 381-5 HEVC Main label automatically. The test checks the coding label, then uses `-c:v hevc` before the MXF input and compares all decoded pictures. For AVC with two frames of decoder lead ffprobe reports one. Check the actual subdescriptor delay and temporal index. For 25 fps mixed audio, ffprobe dates packets at edit boundaries and groups AC-3 frames. Read the negative position fractions in the index per ST 381-4 Annex A. The first AAC offset of −7/15 edit units gives 1,024 samples at 48 kHz. Verify all input audio frames and times, including the grouped AC-3 data. The four additional rates also check the aligned case without these differences.
- The unofficial OggPCM draft is a separate experiment. OMVA recovered all 4,097 stereo frames of the known signal and the final granule. FFmpeg n9.1 could not identify OggPCM. It is excluded from the interoperable Ogg count.
- Wave64 still gives a reasoned error. The cited whitepaper was inaccessible and the GUID list alone does not specify all size and alignment rules. No DVD navigation generation, broadcast buffer certification or hardware playback verification. The OS comparison has not been run on macOS or Windows.

## References

- https://github.com/kajisho5/OMVA/blob/11a5886/docs/frame-extract-spec.md
- https://github.com/kajisho5/OMVA/blob/11a5886/docs/mpegts-spec.md
- https://wiki.multimedia.cx/index.php/ADTS
- https://veovera.org/docs/enhanced/enhanced-rtmp-v2.pdf
- https://wiki.xiph.org/OggPCM
- https://pub.smpte.org/pub/st302/st0302-2007.pdf
- https://dvd.sourceforge.net/dvdinfo/lpcm.html
- https://pub.smpte.org/doc/st381-2/20180102-pub/st381-2-2018.pdf
- https://pub.smpte.org/doc/st381-3/20250129-pub/st381-3-2025.pdf
- https://pub.smpte.org/doc/st381-4/20170525-pub/st0381-4-2017.pdf
- https://pub.smpte.org/doc/st381-5/20230228-pub/st381-5-2023.pdf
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
- https://www.etsi.org/deliver/etsi_en/300400_300499/300468/01.17.01_60/en_300468v011701p.pdf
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
