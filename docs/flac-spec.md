# OMVA Specification for FLAC v0.2 Draft

Created 2027-01-01, last changed 2027-01-02. This document states how the components read FLAC: the files of its own (`.flac`), and its frames in MP4, MOV, Matroska and WebM. Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/flac.rs` (the frames), `src/flac_file.rs` (the file), `src/md5.rs` `src/sound.rs` (decoding for the components) and `src/flac_encoder/` (encoding). decode writes `.flac` files by audio-decode-spec.md §7.5.

## 1. The Design

A FLAC file is read as the movie that it is equivalent to, as in matroska-spec.md §1: one track of sound, whose samples are the frames. All components that read MP4 and MOV files read it with the rules they already have, and remux, cut and join write it into MP4, MOV and Matroska without coding it again.

FLAC loses nothing, and its files state a checksum (MD5) of the sound. **decode therefore writes the samples with the bits that they have, and compares them with this checksum** (§6).

## 2. Evidence

| Question | Source |
|---|---|
| Metadata blocks, frames, subframes, checksums, loudspeakers | RFC 9639 |
| MD5 | RFC 1321 |
| FLAC in Matroska | RFC 9639 §10.2 |
| FLAC in MP4 (`fLaC`, `dfLa`) | "Encapsulation of FLAC in ISO Base Media File Format" 0.0.4, which RFC 9639 §10.3 refers to |
| Real files | The 86 files of the IETF working group for its decoder tests (`flac-test-files`), and files of ffmpeg 9.1 |

## 3. The File

1. The file begins with `fLaC`. The tags of an MP3 file may stand in front of it. They are left out and named
2. The first metadata block is STREAMINFO, and there is no second one. The type 127 is forbidden. Otherwise the result is corrupt_file / invalid_bitstream. A file that ends within its metadata blocks is corrupt_file / truncated
3. Of VORBIS_COMMENT, `TITLE` becomes the title of the movie, and `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` says which loudspeakers the channels are for (RFC 9639 §8.6.2). A mask that is no hexadecimal number, or that has more loudspeakers than the sound has channels, does not count
4. What the movie cannot hold is named in `left_out` and `not_carried_over`: the other comments with their number, APPLICATION, CUESHEET, PICTURE, blocks of a reserved type, and a damaged VORBIS_COMMENT. Padding and the seek table are not named. They say nothing about the sound
5. Bytes in PADDING that are not 0 are accepted, although §8.3 asks for 0. They are no part of the sound

### 3.1 Where the Frames Are

Neither the file nor a frame states how long a frame is. A frame ends where the checksum over all of its bytes, with the stored one at the end, is 0 **and** the header of the next frame, with the right number, begins. If no such place is found, the frame is decoded, which shows its length.

The frames **must** follow each other without a gap, with the numbers of frames (or samples, if the block size varies) that come next. STREAMINFO's sample rate, channels and bits apply to all of them. Only the last one may be shorter than the smallest block size. If STREAMINFO states the number of samples, the frames must have exactly as many: fewer are corrupt_file / truncated, more are corrupt_file / invalid_bitstream.

Bytes behind the last frame are `unrecognized_bytes` if STREAMINFO states the number of samples. If it does not, only the tags of an MP3 file may follow. remux, cut, extract, join and convert state these bytes in `not_carried_over`.

## 4. Frames

The decoder covers the format of RFC 9639: 1 to 8 channels, 4 to 32 bits, all block sizes, all kinds of subframes and of stereo. **Both checksums of every frame are compared.** A sample that does not fit into its bits is an error and is never limited.

What the format rules out is corrupt_file / invalid_bitstream, with the place. A frame that ends with the file, also within its header, is corrupt_file / truncated. A stream that changes its rate, channels or bits, which RFC 9639 §9.1 allows but advises against, is refused.

## 5. Writing into Other Files

1. The metadata block is the STREAMINFO of the file, with the mask if one is stated. Matroska has `fLaC` in front of it (`CodecPrivate`)
2. **If the output does not have all samples of one track, STREAMINFO's number of samples, MD5, and smallest and largest frame are set to 0, which means "not known"** (RFC 9639 §8.2). That is so after cut and join, except where nothing was cut off. The values of the source would be wrong, and a player that compares them would call the sound damaged
3. These fields do not count as a difference between the inputs of join
4. The frames are copied as they are. They keep the numbers that they had in the source. MP4 and Matroska have times of their own, so players do not need these numbers. After a join, a frame that is shorter than the others can lie in the middle
5. A track of a movie can have several sample entries, each with the totals of its own recording. One decoder reads all of them if the rate, the channels, their loudspeakers and the bits are the same. Otherwise the result is unsupported_format / unsupported_format
6. A cut between the edges of frames is stated with an edit list in MP4 and MOV, and with `CodecDelay` and `DiscardPadding` in Matroska. Parts of a join that begin within a frame are refused in Matroska (matroska-spec.md §8.3)

## 6. Decoding

1. decode writes the samples without any change. The samples have 8, 16, 24 or 32 bits in the WAV file. If FLAC states another number, they are the upper bits, and the rest is 0. The header states both numbers (audio-decode-spec.md §7.4)
2. If decode outputs all samples of a track whose STREAMINFO states an MD5, it forms the MD5 of what it decoded. STREAMINFO's number of samples has to be that of the track, or be unknown in a `.flac` file, which is always whole. A difference is corrupt_file / invalid_bitstream. The check `source_md5` is in the report if, and only if, this comparison was made
3. decode takes up to 8 channels. convert encodes one or two, and refuses more with unsupported_format / unsupported_channel_config. analyze then has `unavailable` in the sections on silence and loudness
4. loudness and silence read WAV files only, and return unsupported_format / decode_required for FLAC
5. Where audio-decode-spec.md §5.3 finds the pauses of AAC, a frame of FLAC has its own number of samples instead of 1,024. A pause has at least 768 samples here as well, however long the frames are
6. share writes sections of 16 bits. Samples of 16 bits stay as they are, others become the nearest value, as with a WAV file

## 7. Comparison with ffmpeg

| | OMVA | ffmpeg 9.1 |
|---|---|---|
| The MD5 in the file is compared | Always, if the whole sound is decoded | Not by the decoder. The user has to calculate it (`-f md5`) and compare |
| A changed byte in a frame | An error with the place | Exit code 0. In the test there was no message either, and the samples were wrong |
| A file that is cut off | An error | A message, exit code 0, and the sound up to there |
| Bits of the output | Those of the source | 16 in a WAV file, unless another codec is asked for |
| STREAMINFO after a cut with `-c copy` into MP4 | Number of samples and MD5 "not known" | Those of the source |
| Changes of rate, channels or bits within a file | Refused | Followed |
| Encoding | By decode, with one setting. The finished file is decoded and compared | With a choice of settings. The file is not read back |

## 8. Conformance Testing

`tests/flac/run_tests.py`, and the unit tests in `src/flac.rs`, `src/flac_file.rs`, `src/sound_tests.rs` and `src/mux/tests.rs`.

1. The three examples in RFC 9639, appendix D
2. Files with 1 to 8 channels and 16, 24 and 32 bits, made from known samples: every sample in the WAV file is the same, with the right format, mask and report. Other numbers of bits are in the unit tests
3. remux into MP4, MOV and Matroska, cut and join: ffmpeg decodes the expected samples
4. Damaged files: a changed byte, a wrong MD5, a file that is cut off, a second STREAMINFO
5. Encoding: known samples with 8 to 32 bits and up to 8 channels, from WAV, AIFF, MOV and Matroska. ffmpeg decodes exactly these samples from the file. The bytes are the same with one thread and with several

The 86 files of the IETF are not in the repository. On 2027-01-01, 71 of them were decoded with the MD5 that they state, and 15 were refused with a reason: the 9 files of the group "faulty", and 6 of the group "uncommon", which change their rate, channels or bits, or have no metadata.

## 9. Open Issues

1. Copying FLAC from a movie into a `.flac` file without coding it again, and FLAC as the sound of convert
2. Files without metadata, which begin with a frame (RFC 9639 §9 allows decoding them)
3. Changes of the format within a stream
4. Loudness and silence of more than two channels
5. Cover pictures, and comments other than the title, are named but not carried over

## Change History

- v0.2 (2027-01-02): decode writes `.flac` files
- v0.1 (2027-01-01): first version
