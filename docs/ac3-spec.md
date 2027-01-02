# OMVA Specification for AC-3, E-AC-3 and Files of Frames v0.1 Draft

Created 2027-01-02. This document states how the components read AC-3 and E-AC-3 (Dolby Digital and Dolby Digital Plus) in MP4, MOV, Matroska and transport streams, and files that are nothing but frames of sound: `.ac3`, `.eac3`, and AAC with ADTS headers (`.aac`). Error codes are those of the OMVA Error Taxonomy Registry.

Status: Draft. Reference implementation: `src/ac3/` (the frames), `src/raw_sound.rs` (files of frames) and `src/sound.rs` (decoding for the components). `examples/ac3_encode.rs` encodes AC-3. No component uses the encoder yet.

## 1. The Design

Everything that AC-3 states about its level is an instruction to the player at home: how loud speech is, and how to reduce the dynamic range. **decode returns the sound as it was mixed, applies none of these instructions, and reports the level of speech** (§4). Whoever measures or edits the sound needs the mix. A player needs the instructions.

A file of frames is read as the movie that it is equivalent to, as in matroska-spec.md §1: one track of sound that begins at 0. All components that read MP4 files read it with the rules they already have, and remux, cut and join write it into MP4, MOV and Matroska without coding it again.

## 2. Evidence

| Question | Source |
|---|---|
| Frames, decoding, loudspeakers, dynamic range, `dac3`, `dec3` | ETSI TS 102 366 V1.4.1 |
| ADTS headers | ISO/IEC 14496-3, as far as mpegts-spec.md §2 states it |
| Real files | Files of ffmpeg 9.1, and streams of a generator that uses the syntax of §4.3 at random (§6) |

## 3. Files of Frames

1. The file begins with a frame, possibly behind the tags of an MP3 file. Three frames in a row with the same format, or all frames of a shorter file, show what it is. AC-3 and E-AC-3 begin with 0x0B77, ADTS with twelve bits 1 and the layer 0
2. Each frame states its length, and the next one **must** begin where it ends. Otherwise the result is corrupt_file / invalid_bitstream with the place. Only the tags of an MP3 file may stand between the frames, as in two files that were put together, and behind the last one. `left_out` names those between frames, and those at the end count as `unrecognized_bytes`
3. A frame that the end of the file cuts off is left out. `left_out` names it with the number of its bytes, and they count as `unrecognized_bytes`. A file that ends within its first frame is corrupt_file / truncated
4. Another sample rate, number of channels or codec within the file is unsupported_format / unsupported_format
5. Frames of ADTS lose their headers, as MP4 has no place for them. Frames of several blocks, and those whose channels are only stated inside the sound, are unsupported_format / unsupported_format. The track states that a decoder needs the frame in front of the first one that it plays (`roll`)
6. Such a file states neither how many samples its encoder added in front, nor how many behind. They stay in the sound (audio-decode-spec.md §5.3)

## 4. Decoding

1. What the first frame of a sample entry states counts, not the entry. `dac3` and `dec3` are copies of it. The entries are `ac-3`, `ec-3`, and `mp4a` with the object types 0xA5 and 0xA6. Entries of one track that state the same format are decoded by one decoder, else the result is unsupported_format / unsupported_format
2. A frame of AC-3 has 1,536 samples. One of E-AC-3 has 256, 512, 768 or 1,536, and a sample of a movie can have several of them
3. **All checksums of every frame are compared**, both of AC-3 and the one of E-AC-3. A frame that is damaged or breaks the syntax is corrupt_file / invalid_bitstream
4. The level of speech (`dialnorm`) is `decode.dialogue_level` in the report of decode, in dB of full scale, from -31 to -1. With two programmes in one stream it is that of the first. The changes of the dynamic range (`dynrng`, `compr`) and the coefficients for mixing down are not applied. §6.7.2 of the standard leaves it to the decoder whether it applies `dynrng`
5. The channels are written in the order of a WAV file, and its header states the loudspeakers: 0x60F for 5.1, with the two surround channels at the side. A single surround channel is the one behind the centre (0x100). Two programmes of one channel each are written as left and right
6. The output has 16 bits (audio-decode-spec.md §7.2), and up to 6 channels. Samples beyond full scale are cut off there and nowhere else, so that convert can make a sound quieter without damage. convert encodes one channel, or two that are left and right. It refuses more, and also a centre with a channel of low frequencies, with unsupported_format / unsupported_channel_config. analyze then has `unavailable` in the sections on silence and loudness. loudness and silence read WAV files only
7. Where an encoder wants noise in place of coefficients that it did not store, the decoder chooses the values (§6.3.4 of the standard). OMVA derives them from the last bytes of the frame, so that they do not depend on where decoding begins. Two decoders differ by this noise, and it is not an error
8. A frame is finished by the one behind it, so a part of a track is decoded from one frame earlier on

### 4.1 What Is Refused

Of E-AC-3: dependent and additional substreams (sound with more than 5.1 channels, and Atmos in such streams), the adaptive hybrid transform, enhanced coupling, transient processing, and half the usual sample rates. Of both: a `bsid` of 9, 10 or above 16. The result is unsupported_format / unsupported_format, and the message names the feature and the frame. remux, cut and join copy most of these streams.

### 4.2 Where the Text Allows Two Readings

1. The segments that change the allocation of bits can be "reused" in a block behind one that switched them off. OMVA uses none then. ffmpeg 9.1 uses those before they were switched off
2. §6.2.2.6 counts the bands of the coupling channel from 0. ffmpeg 9.1 decodes such streams differently

Neither case was seen in a file that an encoder wrote.

## 5. Comparison with ffmpeg

| | OMVA | ffmpeg 9.1 |
|---|---|---|
| The dynamic range | That of the mix | Reduced as the stream suggests, unless `-drc_scale 0` is given |
| The level of speech | Reported | Not shown by ffprobe |
| A changed byte | An error with the place | Messages, exit code 0, and wrong sound in this frame |
| A stream whose first frame has channels with long and with short blocks | As the standard says | The first block is wrong. The same frame later in the stream is right |
| 7.1 channels, Atmos, the features of §4.1 | Refused | Not compared, as no such streams could be obtained |
| Encoding by the components | No | Yes |

## 6. Conformance Testing

`tests/ac3/run_tests.py`, and the unit tests in `src/ac3/` and `src/sound_tests.rs`.

1. Nine layouts of loudspeakers with a tone of its own in each channel, coded by ffmpeg as AC-3 and as E-AC-3, in files of their own, MP4, Matroska and transport streams: the channels are in the right order, with the right mask, and the difference to ffmpeg's decoder is no larger than the noise of §4-7
2. Copies and cuts of them, frames with one, two and three blocks, and ADTS
3. Streams of OMVA's own encoder, decoded by OMVA and ffmpeg, which differ by at most one step
4. Damaged files: a changed byte, a lost byte, and a file that is cut off
5. A centre with a channel of low frequencies, a wave beyond full scale that is made quieter, and files that were put together with their tags

Outside the repository, 300 random streams that use all features of AC-3 were compared with ffmpeg 9.1. They contain no noise. All samples differ by at most one step, apart from §4.2 and the first block (§5). No official test streams could be obtained.

## 7. Open Issues

1. The features of §4.1
2. Official test streams
3. The dynamic range and the mixing down of a player, on request
4. Loudness and silence of more than two channels
5. `.ac3`, `.eac3` and `.aac` files as the output, and the encoder in convert

## Change History

- v0.1 (2027-01-02): first version
