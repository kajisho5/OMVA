# OMVA Specification for AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU v0.1 Draft

Created 2027-01-02. This document states how the components read files in these formats, and how they decode the two kinds of sound that most of them contain: MP3 within a movie, and sound that is not compressed. Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/avi_file.rs`, `src/flv_file.rs`, `src/ogg_file.rs`, `src/mpeg_ps_file.rs`, `src/mxf_file.rs`, `src/pcm_files_file.rs` (AIFF, AIFF-C, CAF, AU, RF64 and BW64), `src/byte_stream.rs` (pictures with start codes) and `src/sound.rs` (decoding).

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

## 5. MP3 within a Movie

1. The coding is that of audio-decode-spec.md §6. Each sample is exactly one frame of Layer III; anything else is corrupt_file / invalid_bitstream. Sampling rate and channels have to stay the same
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

`tests/readers/run_tests.py` compares every packet of 200 files with those of ffprobe by their SHA-256, and reads 2,400 damaged files.

## 8. What Is Not Done

- Writing these formats
- Several MPEG-4 pictures in one packet of AVI, which older DivX and Xvid files have, and H.263, VP6 and Screen Video in FLV without a stated size
- Wave64; encrypted FLV; MXF whose media lies in other files, or with several pieces on a track
- Vorbis and Opus can be copied but not decoded, and MPEG audio of Layers I and II neither
- Files of cameras, capture cards and recorders were not at hand

## 9. Change History

- v0.1 (2027-01-02): first version
