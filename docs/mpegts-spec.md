# OMVA Specification for MPEG Transport Streams v0.1 Draft

Created 2027-01-01. This document states how the components read MPEG transport streams (`.ts`, `.m2ts`, `.mts`). Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/transport.rs` (packets, tables, sound), `src/byte_stream.rs` (pictures), `src/h265.rs` (parameter sets of HEVC) and `src/mux/foreign.rs` (the movie). Writing is not implemented.

## 1. The Design

A transport stream is read as the movie that it is equivalent to, as in matroska-spec.md §1. All components that read MP4 and MOV files read it with the rules they already have.

One thing differs. The bytes of a frame do not lie next to each other in the file: a packet has at most 184 of them. The movie therefore lies over the **elementary streams**, which are collected from the packets when they are read. An index with an entry for every 64 KiB of the file leads to the packets, so that the memory in use does not grow with the size of the streams.

**What is missing in the file is an error or is named in the report, never a silent gap** (§3, §7).

## 2. Evidence

| Question | Source |
|---|---|
| Packets, PES, tables, types of streams, times | Rec. ITU-T H.222.0 (08/2023) |
| Pictures of H.264 and HEVC in a byte stream | Rec. ITU-T H.264 (06/2026) and H.265 (01/2026), Annex B, and §7 of each |
| Pictures of MPEG-2 and MPEG-1 | Rec. ITU-T H.262 (07/1995). Later editions could not be obtained |
| Headers of AC-3 and E-AC-3 | ETSI TS 102 366 V1.4.1 |
| Descriptors of DVB, PIDs of its tables | ETSI EN 300 468 V1.17.1 |
| Types 0x80 to 0xA2 on Blu-ray discs (`HDMV`) | General descriptions only, as the specification is not public. Checked with files of ffmpeg 9.1 for AC-3 |

## 3. The File

1. Packets have 188 bytes, with nothing else, with four bytes in front of each (192, M2TS), or with 16 behind it (204). The byte 0x47 at five positions with one of these distances decides
2. Each packet begins with 0x47. Otherwise, and if a packet has its error bit set, the file is corrupt_file / invalid_header. Bytes behind the last whole packet are `unrecognized_bytes`
3. **A packet may be sent twice** (H.222.0 §2.4.3.3). The second one counts for nothing. Only its clock may differ
4. **If a counter shows that packets of a stream are missing, the result is corrupt_file / truncated**, with the place. The sound or the picture there cannot be repaired, and a copy without them would look complete
5. Tables are checked against their checksum. A wrong one is corrupt_file / invalid_header. A file without the table of a program (PMT) is corrupt_file / missing_required_box. Tables may stand behind the first packets of the streams
6. A program may add a stream. What the file has of it in front of the table that describes it is left out and named. If a stream changes its codec, the result is unsupported_format
7. **More than one program with content is unsupported_format**, as each has its own clock. Programs that only a table mentions do not matter
8. An encrypted stream is unsupported_format / unsupported_combination
9. If the clock (PCR) goes back, or is marked as discontinuous and jumps by more than a second, several recordings lie one behind the other. That is unsupported_format
10. A PES packet must be as long as it says, except that the length of one with pictures may be missing or too small

Times have 33 bits and begin again after 26.5 hours. Each is completed to the value that is next to the one before it in the file. The movie begins with what is played first.

## 4. Streams

| Type | Codec | In the movie |
|---|---|---|
| 0x1B | h264 | `avc1` |
| 0x24, or `HEVC` | hevc | `hvc1`, or `hev1` if parameter sets change |
| 0x01, 0x02 | mpeg1video, mpeg2video | `mp4v` |
| 0x03, 0x04 | mp3, mp2 or mp1, as its frames say | `mp4a` |
| 0x0F | aac (ADTS) | `mp4a` |
| 0x81, `AC-3`, descriptor 0x6A | ac3 | `ac-3` |
| 0x87, `EAC3`, descriptor 0x7A; 0x84, 0xA1 with `HDMV` | eac3 | `ec-3` |
| 0x10, 0x11, 0x15, 0x21, 0x33, and DTS, TrueHD, Opus, AV1, PCM and subtitles of Blu-ray, DVB subtitles, teletext, KLV | their name | A track that is described, but not written or decoded |
| 0x05, 0x0A to 0x0D, 0x14, 0x86 | sections | Only named in the report |
| anything else | `unknown` | A track that is described, but not written or decoded |

A four-letter name is the format identifier of a registration descriptor. The language comes from the descriptors 0x0A, 0x56 and 0x59.

A component that would have to copy a track of the second-last group returns unsupported_format / unsupported_codec. `remux --without` leaves it out.

## 5. Pictures

1. A new picture begins where the standard of the codec says so, not where a PES packet begins. A PES packet may hold several pictures, or a part of one. A time belongs to the first picture that begins in its packet. Two fields are one picture with the time of the first one, if the standard of the codec makes them a pair (H.264 §3.36 and §3.37, H.262 §6.1.1.4.1)
2. H.264 and HEVC: start codes become lengths of four bytes. Delimiters, filler data and the ends of sequences are left out, and so are parameter sets that the sample entry states. All other units are kept
3. A picture without a time is unsupported_format, except in MPEG-1 and MPEG-2, where the order and the rate of the pictures state it
4. **The movie begins with the first picture at which a decoder can begin**: an IDR picture or one with a recovery point in H.264, IRAP in HEVC, an I picture in MPEG-1 and MPEG-2. Pictures in front of it are left out and named. Only IDR pictures of H.264 become sync samples
5. Pictures that follow such a picture but are shown before it refer to pictures in front of it. They are left out and named. If later pictures of H.264 refer to them, they stay, and the edit list hides them
6. If no picture of a stream can begin it, or its parameter sets are missing, the result is unsupported_format
7. If the size of the pictures changes, the result is unsupported_format
8. A second view or further layers of H.264 and HEVC are left out and named
9. The last picture lasts as long as the one before it. A single one lasts as long as the rate says that the stream states. If it states none, the result is unsupported_format

## 6. Sound

1. The frames are found by their headers. Bytes in front of the first frame are left out and named. In front of it a frame counts only if another one follows it. Behind the first frame, everything else than a frame is corrupt_file / invalid_bitstream
2. The length of a frame comes from its header. Times only decide where a part begins (matroska-spec.md §4.2)
3. AAC loses its ADTS header. Frames with several blocks, and those whose channels are only stated inside the sound, are unsupported_format
4. Dependent frames of E-AC-3 belong to the sample of the frame in front of them
5. If the sample rate, the channels or the codec change, the result is unsupported_format
6. A track of AAC gets a sample group of the type `roll` and an edit list, as in matroska-spec.md §4.2

## 7. The End of a Recording

Recordings end anywhere. An incomplete frame of sound at the end is left out and named with its number of bytes. An incomplete last picture is left out and named as well: one whose PES packet is shorter than it says, or, if it does not say, one whose last packet is full to the end.

**Limit**: one in 184 complete pictures fills its last packet by chance. If it is the last one of a file without stated lengths, it is left out although it is complete. The report names it. If the incomplete picture is the only one, the whole stream is left out and named.

## 8. In the Reports

- `format_name` is `mpegts`
- remux, cut, extract, join and convert list what the movie lacks in `not_carried_over`. probe, decode, black and analyze list it in `left_out` (probe-spec.md §8), which JSON and XML only have if something was left out
- Every PID that is not read is named with what it is, or with "no table describes it"

## 9. What Is Not Supported

- Writing
- Several programs, recordings that were put one behind the other, and streams with lost packets (§3)
- AAC in M2TS without a descriptor: ffmpeg writes it as private data, and nothing in the file says what it is
- cut, frame, black and convert can begin to decode H.264 only at an IDR picture, as in all movies
- A clock that jumps forward without being marked is taken as it is: the movie has a pause there, as the file says
- MPEG-1 pictures whose samples are no squares

## 10. Tests

- `src/transport_tests.rs`: streams that are put together packet by packet. Each packet is sent twice in turn, and each that others of its stream follow is lost in turn. 3,000 damaged streams
- The same file has pictures that consist of two fields, in H.264 and in MPEG-2, and HEVC pictures in front of the first key frame that can and that cannot be decoded
- `tests/mpegts/run_tests.py`: eleven streams of ffmpeg 9.1 become MP4 and MKV. Every picture, every sample of sound and the distance between both stay the same. Recordings that begin and end in the middle keep what is complete. The boxes for H.264, HEVC, AC-3 and E-AC-3 are the same bytes as those of ffmpeg

## Change History

- v0.1 (2027-01-01): First version
