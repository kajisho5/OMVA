# OMVA Specification for AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF, AU and Streams without a Container v0.5 Draft

Created 2027-01-02. This document states how the components read and write files in these formats, and how they decode the two kinds of sound that most of them contain: MPEG audio within a movie, and sound that is not compressed. Streams that have no container, uncompressed pictures, H.261, Theora and ADPCM follow in §9 to §11. Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/avi_file.rs`, `src/flv_file.rs`, `src/ogg_file.rs`, `src/mpeg_ps_file.rs`, `src/mxf_file.rs`, `src/pcm_files_file.rs` (AIFF, AIFF-C, CAF, AU, RF64 and BW64), `src/byte_stream.rs` (pictures with start codes), `src/sound.rs` (decoding), `src/writers/` and `src/mux/container.rs` (writing), `src/elementary/` (§9), `src/plain_pictures.rs`, `src/theora_dirac_h261/h261/`, `src/theora_full/` (§10) and `src/adpcm_file.rs` (§11).

## 1. The Design

**Each of these files is read as a movie.** A reader describes the tracks, their samples and the times in the boxes of MP4, and everything behind it is the code that reads MP4 (movie-model-spec.md §7). A component therefore treats an AVI file by the same rules as an MP4 file, and its output is verified in the same way. The media stays where it is; no copy of it is made.

What a file contains that a movie does not take over is named in `left_out`. What contradicts itself, or ends too early, is an error.

## 2. Evidence

| Question | Source |
|---|---|
| AVI | Microsoft, [AVI RIFF File Reference](https://learn.microsoft.com/en-us/windows/win32/directshow/avi-riff-file-reference) and the structures it links; OpenDML AVI File Format Extensions 1.02 (https://www.jmcgowan.com/odmlff2.pdf) |
| FLV | Adobe, [Video File Format Specification 10.1](https://veovera.org/docs/legacy/video-file-format-v10-1-spec.pdf), Annex E |
| Ogg | [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533), [RFC 7845](https://www.rfc-editor.org/rfc/rfc7845) (Opus), [RFC 9639](https://www.rfc-editor.org/rfc/rfc9639) §10.1 (FLAC), [Vorbis I](https://xiph.org/vorbis/doc/Vorbis_I_spec.html) |
| MPEG-PS | ITU-T H.222.0 §2.5; for AC-3, ETSI TS 102 366 |
| MXF | SMPTE ST 377-1, ST 378, ST 379-1, ST 381-1, ST 382, ST 390 and the registers of SMPTE |
| AIFF, AIFF-C | Apple, [AIFF-C draft of 1991-08-26](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/Docs/AIFF-C.9.26.91.pdf) |
| CAF | Apple, [Core Audio Format Specification 1.0](https://developer.apple.com/library/archive/documentation/MusicAudio/Reference/CAFSpec/CAF_spec/CAF_spec.html) |
| AU | The description of the format at McGill University (https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AU/AU.html) |
| RF64, BW64 | EBU Tech 3306, ITU-R BS.2088 |
| IVF | The description at https://wiki.multimedia.cx/index.php/Duck_IVF. No standard of it exists |
| H.261 | ITU-T H.261 |
| The numbers of the kinds of ADPCM in WAV | RFC 2361, appendix A |
| Uncompressed pictures | Apple, [TN2162](https://developer.apple.com/library/archive/technotes/tn2162/_index.html) and the QuickTime File Format; Microsoft, [BITMAPINFOHEADER](https://learn.microsoft.com/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader) and the [YUV formats with 8 bits](https://learn.microsoft.com/windows/win32/medfound/recommended-8-bit-yuv-formats-for-video-rendering) |
| ADPCM | Microsoft, "New Multimedia Data Types and Data Techniques"; Apple, QuickTime File Format and Core Audio Format |
| Theora | Its specification could not be opened (the host is blocked here). The decoder is confirmed by files of libtheora and by what ffmpeg 9.1 decodes from them |
| The order of the pictures of H.264 | ITU-T H.264 §8.2.1 |
| The order of the pictures of MPEG-4 Visual, and its start codes | Descriptions of ISO/IEC 14496-2. Its text was not opened |
| A-law and µ-law | ITU-T G.711 |
| Real files | Files of ffmpeg 9.1 (§7). None of cameras or recorders were available |

The full tables of MPEG-1 Systems (ISO/IEC 11172-1) could not be opened. The older packets are read by descriptions of them.

## 3. Which Files

The first bytes decide, never the name of the file: `RIFF` with `AVI ` at offset 8, `FLV` with version 1, `OggS`, a pack header 00 00 01 BA, the partition pack of MXF, `FORM` with `AIFF` or `AIFC` at offset 8, `caff`, `.snd`, `RF64` and `BW64`. Wave64 is named and refused, as by probe-spec.md §3, because its specification could not be opened.

probe reports `format_name` as `avi`, `flv`, `ogg`, `mpeg`, `mxf`, `aiff`, `caf` or `au`. RF64 and BW64 are WAV files with other sizes and count as `wav`; decode has nothing to decode in them.

## 4. Times

1. **AVI** states no times. A packet lasts one unit of its stream, and the n-th packet is the n-th one. A packet without content repeats the picture in front of it, which is shown for longer
2. **H.264 in AVI** has start codes, and its packets lie in the order in which they are decoded. The pictures are shown in the order of H.264 §8.2.1, each at one of the times that the packets have. `pic_order_cnt_type` 1 is unsupported_format there. In the movie, each NAL unit has its length in front of it. If the stream begins within an open group, the movie begins with the first picture that can be decoded right
3. **MPEG-4 Visual in AVI** is ordered in the same way: a picture is shown behind the B pictures that follow it. If the format of the stream lacks the header of the layer, it is taken from the first picture; if it is not there either, the file is corrupt_file / invalid_bitstream. Several pictures in one packet are unsupported_format. For other codecs with pictures that depend on each other, `left_out` names the order as unknown
4. **MPEG audio and AC-3 in AVI** are divided into their frames, which follow each other without a gap. The packets need not begin where a frame does
5. **FLV** states whole milliseconds. Sound follows without a gap as long as the times allow it (matroska-spec.md §4), so that a frame has exactly its number of samples. A tag with several frames of MP3 gives a sample for each
6. **Ogg** states the number of samples behind a page. A file of several links is played one behind the other **on the same tracks**. If the links have another number of streams, or streams of another format, it is unsupported_format: on tracks of their own, players would play only one of them
7. **MPEG-PS** has a clock that need not begin at 0. The movie begins with the first thing that is played, as for a transport stream (mpegts-spec.md §4)
8. **MXF** states the order in its index, and the rate of each track. If there is no index, or one without an order although it names B pictures (ffmpeg writes such files), the order of H.264 comes from the stream, and HEVC and MPEG-2 are unsupported_format
9. **AIFF, AIFF-C, CAF, AU, RF64, BW64** have one track that begins at 0

A track states what a decoder needs in front of each sample: one frame for AAC, and 80 ms for Opus (RFC 7845 §4.6). FLV with pictures other than H.264 has to state their size in its metadata.

## 5. MPEG Audio within a Movie

1. The coding is that of audio-decode-spec.md §6. Each sample is exactly one frame, and all are of the same layer; anything else is corrupt_file / invalid_bitstream. Sampling rate and channels have to stay the same. Layers I and II follow audio-decode-spec.md §6.5, and points 3 to 5 are about Layer III alone
2. What is played follows from the edit list alone. An info tag within a track has no meaning
3. The data of a frame can begin up to 511 bytes in front of it, or 255 at less than 32 kHz. Only main data counts for that: of each frame, the header, the checksum and the side information don't (`mp3::reach`). In front of the first frame that is heard, **as many frames are decoded as hold these bytes, and two more**, whose lines and samples reach into the next ones
4. cut keeps the same frames in front of a part. Until v0.5 of its specification it counted whole frames and kept one more. With small frames, the first 23 ms of the part sounded different from the source then
5. `decode.silent_frames` also counts a frame right in front of the first one that is heard, if its data are missing. The first samples that are heard are wrong then

## 6. Sound That Is Not Compressed

1. Whole numbers with 8, 16, 24 or 32 bits, real numbers with 32 or 64 bits, each with the lowest or the highest byte in front, and the A-law and µ-law of G.711. Samples of 8 bits are without a sign in AVI, FLV, RF64 and Matroska, and have one in AIFF, CAF, AU and the entries `sowt`, `twos` and `ipcm`
2. Each point in time is a sample of the movie, whatever the packets of the file are. In the tables, samples of equal size take no space of their own
3. decode writes whole numbers as they are, like those of FLAC (audio-decode-spec.md §7.4). A-law and µ-law give 16 bits. Real numbers become 16 bits by audio-decode-spec.md §7.2
4. Nothing in these files says which loudspeakers more than two channels are for. The output states none
5. Samples of 12 and 20 bits and other packed samples are refused by name

## 7. How This Is Verified

`tests/containers/run_tests.py` makes files with ffmpeg 9.1 and compares

- the samples of decode, and those of a part that cut makes, with the source or with what ffmpeg decodes: exactly for whole numbers and FLAC, within one step of 16 bits for MP3 and real numbers
- the pictures of copies in MP4 and MKV, in their order and with their times, with those of the source: H.264 with and without pictures that refer to later ones, open groups of pictures, and interlaced ones; MPEG-2; Motion JPEG
- three pictures of frame with the source and its neighbours
- files that ffmpeg does not write, put together by `tests/containers/avi.py`: packets that end within a frame, settings of a decoder that are only in the first picture, a start within an open group, and hostile numbers

`tests/written-containers/run_tests.py` writes 16 movies to each of the 12 formats. ffmpeg 9.1 has to decode the same pictures and samples from the 51 files that come about as from their sources, and every packet has to have its time. None may have more than 1.25 times the bytes of a file of ffmpeg. The other 141 have to be refused, without a file. 74 files of 23 movies in all 20 codecs were compared once in the same way, all without a difference.

`tests/more-formats/run_tests.py` covers §9 to §11. ffmpeg 9.1 writes the files. Streams have to have the same packets before and after, and a copy the same times. Uncompressed pictures have to be the same down to the last bit, those of H.261 and Theora within what the standard leaves open and exactly, and the samples of ADPCM exactly.

`tests/readers/run_tests.py` compares every packet of 200 files with those of ffprobe by their SHA-256, and reads 2,400 damaged files.

## 8. Writing These Formats

1. remux, cut, join and convert write them. **The end of the output's name decides**, and capitals make no difference:

| End of the name | Format | Codecs |
|---|---|---|
| `.avi` | AVI with the indexes of OpenDML | H.264, MPEG-4 Visual, MPEG-1 and MPEG-2, Motion JPEG, VP8, VP9, AV1, PNG; AAC, AC-3, MPEG audio of Layers II and III, PCM, A-law and µ-law |
| `.flv` | FLV | H.264, HEVC, AV1, VP9; AAC, MP3, AC-3, E-AC-3, FLAC, Opus; PCM of 8 and 16 bits with 5,512, 11,025, 22,050 or 44,100 Hz |
| `.ogg`, `.oga`, `.opus` | Ogg | Opus, FLAC, Vorbis |
| `.mpg`, `.mpeg` | MPEG program stream | MPEG-1 and MPEG-2; AC-3, MPEG audio of Layers II and III |
| `.ts`, `.m2t` | MPEG transport stream | H.264, HEVC, MPEG-1 and MPEG-2; AAC, AC-3, MPEG audio of Layers II and III |
| `.mxf` | MXF, OP1a | One track of H.264 or HEVC and one of PCM that end together, or one of them alone |
| `.aif`, `.aiff`; `.aifc`; `.caf`; `.au`; `.rf64`; `.bw64` | The format of that name | PCM. AIFF has whole numbers only, CAF none of 8 bits |

2. **Only what the components can read again is written**, because the output is verified by reading it. Compared are, for each track: the kind and the codec, the number of samples, the SHA-256 of all their bytes, the key frames, the size or the sampling rate, and the time of every sample. H.264 and HEVC are compared unit by unit, without those that a stream with start codes repeats in front of a key frame. The times may differ by what the format rounds to: 1 ms in FLV, 1/90,000 s in the streams of MPEG, and 1 ms for Vorbis from Matroska
3. **These formats have no edit list.** Pictures that are decoded and not shown, as cut leaves them in front of a part that does not begin at a key frame, are therefore unsupported_format / unsupported_edit_list, and so are a part at another speed, and sound whose pieces have something between them that is not to be played, as join makes them of AAC. MP4, MOV and MKV can state all that
4. Sound in front of the beginning and behind the end stays in the file and is heard, for instance the 1,024 samples that an encoder of AAC needs to begin. `not_carried_over` states how long both are
5. `not_carried_over` also names what the format has no place for: the direction in which a picture is to be turned, its colours, the shape of its pixels, languages, names, chapters, tracks with timecodes, and boxes outside of the movie. Subtitles are refused, because a movie without them is another one
6. **AVI** counts pictures and frames of sound from the beginning. A track may therefore begin up to half a picture or half a frame too early or too late, and `not_carried_over` says so. The pictures begin with the first place, so a program that guesses the times of H.264 from this order shows the sound earlier than the pictures by the number of pictures that are put back. ffmpeg 9.1 does so. PCM has the lowest byte in front
7. **FLV**: HEVC, AV1, VP9, AC-3, E-AC-3, FLAC and Opus use the codes of Enhanced RTMP. Old players do not know them
8. **The clock of an MPEG stream** begins at 0, and the first packet is decoded at 0.5 s or later. It does not turn round unless the movie is longer than 26.5 hours
9. Samples of 8 bits get a sign in AIFF, which has no others. That changes no sound
10. The files have 0.8 to 1.08 times the bytes of those of ffmpeg 9.1. Only a transport stream with nothing but sound has 1.15 to 1.23 times as many, because the clock and the tables have packets of their own

## 9. Streams without a Container

1. A file can have nothing but a stream: H.264, H.265, H.266, MPEG-1 and MPEG-2 with start codes, AV1 as a sequence of OBUs, H.261, and the sound of ac3-spec.md §3. IVF and YUV4MPEG2 have a header of their own for pictures, too. All are read as movies. `probe` can read H.266, and no component writes it: the record that an MP4 file needs is not formed
2. **The times have to be stated.** MPEG-1, MPEG-2, H.261, IVF and YUV4MPEG2 state them. H.264, H.265, H.266 and AV1 can do so, if they promise pictures at even distances. If a stream does not, it is unsupported_format / missing_frame_rate. No rate is assumed: ffmpeg takes 25 pictures per second, and a movie with 30 plays too slowly then, without a word about it
3. Encoders often write a clock and leave the promise out, as x264 and x265 do when ffmpeg calls them. The error then has `details.likely_rate`, which is what the clock would give. **`remux --input-rate <rate>` states the rate**, as a whole number, a decimal or a fraction. For a file that states its times, it is invalid_argument / invalid_request
4. H.261 counts its pictures in 30000/1001 of a second. Pictures that the encoder left out show in this count, and the one in front of them stays; its still images of twice the size (Annex D) are refused
5. The end of the output's name decides about writing:

| End of the name | What is written |
|---|---|
| `.h264`, `.264`, `.avc` | H.264 with start codes and with the parameter sets in front of each key frame |
| `.h265`, `.265`, `.hevc` | H.265 in the same way |
| `.m1v`, `.m2v` | MPEG-1, MPEG-2 |
| `.obu` | AV1 with temporal delimiters |
| `.ivf` | AV1, VP8 or VP9 with its times |
| `.ac3`, `.eac3`, `.ec3`, `.aac`, `.adts`, `.mp3` | The frames of the sound, one behind the other |

6. **One track only.** A movie with a second one is refused, and `--without` or `extract` chooses. Nothing but IVF has times. So pictures have to follow each other evenly, and what is lost is named in `not_carried_over`: the rate if the stream does not state it, the beginning, the colours and the other things of §8-5
7. The output is read again and compared with the movie as in §8-2. Delimiters and filling units are left out of the comparison, because they carry nothing. If the stream does not state its rate, that of the movie is used for reading it
8. Within a stream, the size of the pictures, the rate and the format of the samples have to stay the same. Fields of H.264 that are not paired, H.265 in fields, hidden pictures of VP8, VP9 with 4:4:0 and several blocks in a frame of ADTS are unsupported_format. The checksums of ADTS are not calculated

## 10. Uncompressed Pictures, Hap, H.261 and Theora

1. **Uncompressed pictures** have whole pictures as samples, and the entry says how the bytes are arranged. Decoded are
   - of QuickTime: `2vuy`, `yuvs`, `yuv2`, `v210`, `v216`, `v308`, `v408`, `v410`, `r210`, `R10k`, `b16g`, `b48r`, `b64a`, `24BG`, `BGRA`, `RGBA`, `L555` and `raw ` with 16, 24 and 32 bits
   - of Windows (AVI, and Matroska with `V_MS/VFW/FOURCC` or `V_UNCOMPRESSED`): RGB with 15, 24 and 32 bits, `I420`, `IYUV`, `YV12`, `NV12`, `P010`, `Y42B`, `Y800`, `GREY` and the codes above
   - YUV4MPEG2 with 4:2:0, 4:2:2, 4:4:4, with opacity and without colour, up to 16 bits
2. A sample has to have exactly the bytes that its pictures need. Rows of `v210`, `r210` and `R10k` may be longer, as Apple's software writes them. Bits that have to be 0 and aren't are corrupt_file / invalid_bitstream
3. RGB of Windows begins with its last row, unless its height is negative. The fourth byte of its 32 bits means nothing and is ignored. The opacity of `v408` goes from 16 to 235 by TN2162. `r210` and `R10k` are taken as full range
4. Formats with a table of colours, Hap with real numbers or with opacity alone, and 4:1:1 are refused by name
5. **Hap** is decoded from MOV, AVI and Matroska. **H.261** has pixels of 12:11. **Theora** is decoded from Ogg and Matroska; its size is that of the part that is to be shown, and the number of pictures has to be what the positions in the file say
6. frame, black, faults and convert use all of them. They can be copied to where the codec has a name: uncompressed pictures and Hap to MOV, Matroska and AVI, H.261 within MOV and MP4, Theora to Matroska. AVI has `2vuy` under the name `UYVY`, and no RGB. convert writes `2vuy`, `v210`, `v308`, `v408`, `v410`, `r210`, `R10k`, `raw ` and Hap anew (convert-spec.md §5.9)

## 11. ADPCM

1. Decoded are Microsoft's kind (WAV, AVI, MOV, Matroska), IMA's in the blocks of Windows and in the packets of QuickTime (`ima4` of MOV and CAF), and those of Yamaha and Oki. The result has 16 bits and is exact, because the formats define the arithmetic with whole numbers
2. **What the file states about the number of samples counts.** The last block is filled up, and the `fact` chunk of WAV, the `pakt` chunk of CAF and the table of MOV say how much of it is sound. ffmpeg 9.1 plays the filling of WAV and MOV as well. A statement that the blocks cannot contain is corrupt_file / invalid_header
3. Each block is a sample of the movie, also where MKV and AVI put several into a packet, because decoders take a sample of a MOV file for one block. Yamaha and Oki have no blocks with a head; they are divided every 1,024 frames and decoded one after the other from the start, so a part of them cannot begin in the middle
4. In AVI, the rate of the samples in the format tells the times. The header states the speed in whole bytes a second. If it is more than 2 % off, `left_out` says so: ffmpeg 9.1 writes a third of the speed for Yamaha's kind
5. A WAV file with ADPCM is read as a movie, unlike one with PCM. loudness and silence ask for a decoded file first
6. ADPCM of Windows can be copied to MP4, MOV, Matroska and AVI, and `ima4` within MOV and MP4. Its description is that of QuickTime for packets (version 1, compression ID −2, the number of samples in a packet, and the box `wave`), and the file is a QuickTime file. Apple's software refuses such sound in an entry of version 0. It is not written to WAV and CAF. convert encodes all kinds but that of Oki (convert-spec.md §4.7)

## 12. What Is Not Done

- Writing other combinations than those of §8: PCM, E-AC-3, Opus and DTS in the streams of MPEG, pictures in Ogg, several tracks in MXF, A-law and µ-law in the formats for sound alone, and cutting AAC apart to join it without an edit list
- Several MPEG-4 pictures in one packet of AVI, which older DivX and Xvid files have, and H.263, VP6 and Screen Video in FLV without a stated size
- Encoding H.261, Theora and the ADPCM of Oki, and H.266 without a container
- Official test files for Theora, and files of cameras with uncompressed pictures
- Wave64; encrypted FLV; MXF whose media lies in other files, or with several pieces on a track
- Vorbis and Opus can be copied but not decoded
- Files of cameras, capture cards and recorders were not at hand

## 13. Change History

- v0.5 (2027-01-02): AVI has FFV1, uncompressed pictures, Hap and ADPCM (§10, §11), which convert can write anew
- v0.4 (2027-01-02): streams without a container (§9), uncompressed pictures, Hap, H.261 and Theora (§10), ADPCM (§11)
- v0.3 (2027-01-02): MPEG audio of Layers I and II is decoded (§5)
- v0.2 (2027-01-02): the formats are written (§8)
- v0.1 (2027-01-02): first version
