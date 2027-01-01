# OMVA Encode Backend Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA Encode Backend Contract Specification |
| Version | 0.10-draft (2027-01-01) |
| Status | **Draft, unpublished**. The contract for encoders: H.264 (§2 to §10) and AAC-LC (§11) |
| Reference implementation | `src/h264_encode.rs` with `src/h264_encode_order.rs`, `src/h264_encode_scene.rs`, `src/h264_encode_motion.rs`, `src/h264_encode_path.rs`, `src/h264_encode_large.rs`, `src/h264_cabac_choose.rs` and `src/h264_cabac_write.rs`: H.264 High profile, and `src/aac_encode.rs`: AAC-LC. Pure Rust, without external crates |
| Primary standard references | ITU-T H.264 / ISO/IEC 14496-10 (the syntax and the decoding process that a stream has to follow), ISO/IEC 14496-15 (the length in front of a NAL unit), ISO/IEC 14496-3 (AAC) |
| Referenced specifications | Video decode backend specification 0.10 (configuration record, access unit, the decoding process), audio decode specification (§5, what the decoder of AAC-LC reads), contracts and proofs 0.10 |

## 1. Positioning of this Specification

- This specification defines the contract between a component that has pictures or sound and needs them compressed, and the encoder that does it. It states what an encoder accepts, what it returns, how it fails, and how its result is judged
- **All encoders and decoders of OMVA are written for OMVA** (decision of the owner, 2026-12-25; Overall Design §5). Ideas come from the standards, from papers and from what other projects publish about their design. The source code of other encoders is not read, so that the result owes nothing to it
- "Correct" and "good" are two questions. Correct means that every decoder that follows the standard shows the picture that the encoder states (§5). It holds without exception, or the work fails. Good means few bits for the same quality and little time. It is measured (§8), and where OMVA is behind, this document says so
- An encoder is part of the program. It opens no files, starts no processes, and knows neither the time nor the environment
- Normative expressions: "**must**" and "**must not**" are conditions for conformance. Passages that begin with "Currently" describe the reference implementation

## 2. Request

| Item | Type | Meaning |
|---|---|---|
| width, height | Integer | Size of the pictures in luma samples. Both must be even, because two samples in a row and two rows share their colour |
| rate | Fraction | Pictures per second. If the pictures do not all last equally long, how many there are at most |
| is_rate_constant | Boolean | Whether all pictures last equally long |
| qp | 0 to 51 | The quantisation parameter of the P pictures. 0 is the finest. 6 more double the step. The other pictures get one that is a fixed step away from it (§4.1) |
| key_interval | Integer, at least 1 | The first picture that begins so much time or more after a key frame is one again. The unit is that of the durations of the pictures |
| color | as in the decode backend specification §6.2 | What the samples mean. The encoder states it in the stream and changes no sample because of it |
| sample_aspect | Two integers, optional | The shape of a sample |

- The pictures are 8-bit 4:2:0, handed over one after the other in the order in which they are shown: three planes without gaps between the rows
- The request must be checked as a whole before the first picture is encoded. What cannot be carried out is an error at that moment and not after minutes of work
- Outside the display area, up to the next multiple of 16, the encoder repeats the last column and the last row. The stream states the display area by cropping

## 3. Response

For each picture, in the order in which they have to be decoded (§4.1):

| Item | Meaning |
|---|---|
| data | The access unit. Its NAL units each follow their length in 4 bytes |
| number | Its place among the pictures as they are shown, from 0 |
| is_key | Whether it is a key frame. A key frame is an IDR picture, and no later picture refers to anything before it |
| digest | The digest of the display area of the picture that every decoder shows (§5) |
| squared_error | The sum of the squared differences between that picture and the one that was handed over, over the luma samples of the display area |
| luma | The luma samples of that picture, for checks that need more than a digest |

Each picture is handed over with its duration, so that the distance of key frames is a time and not a number of pictures. The caller can demand that a picture comes after all earlier ones in decoding order as well. convert needs this at the end of a movie (convert-spec.md §5.4).

The configuration record with the parameter sets can be had before the first picture. The parameter sets are there and nowhere else.

**Sections can be joined.** The parameter sets must depend on the request alone and not on the pictures, and the first picture is a key frame. So several workers can encode sections of a movie at the same time, and the sections follow each other in one track without being encoded again.

- Two key frames in a row must differ in `idr_pic_id` (§7.4.3 of H.264), also where two sections meet. So an encoder is told which section it encodes, counted from 0. The first key frame of a section has the number 0 or 1, in turn from section to section, and the ones after it have 2 and 3 in turn

**Pictures can be encoded side by side.** What a picture needs of others are samples and motion, row by row, and nothing that is known only at its end. So the encoder begins a picture as soon as a processor core is free, and lets it wait for the rows that it looks at.

- The bytes, the digests and the first error must not depend on the number of cores. After an error, up to 18 pictures that were handed over before it can be missing
- The encoder holds the pictures of a group (§4.1) until the last one of them and two more are there, and at most two pictures more than there are threads while they are encoded
- There are so many threads at most that all of this takes about 1 GiB: 1.5 bytes for each luma sample of a picture in a group, and 10 bytes while it is encoded. For 3840x2160 that is 8 threads, for 1920x1080 it is 47. More memory for more cores would have no end. Only if this is not enough for one thread, as for 7680x4320, it takes more
- This rests on a QP that is known before the picture. A later version that chooses the QP by the size of the pictures before may only use those that every number of cores has finished

## 4. The stream

- High profile (100) without constraint flags, 4:2:0 with 8 bits, no scaling matrices, the same quantiser for luma and chroma, progressive, one slice per picture, CABAC
- The level is the first one of Table A-1 whose limits for macroblocks per second, macroblocks per picture, width, height and reference pictures are kept. The limit for the bit rate is **not** looked at, because the rate is not known in advance. Vertical motion keeps to what the level allows
- Pictures are not decoded in the order in which they are shown (§4.1). The stream states how many pictures a decoder has to put in order (`max_num_reorder_frames`) and how many it keeps (`max_dec_frame_buffering`). A file needs composition offsets
- A picture refers to nothing before its key frame, and all pictures in front of a key frame are decoded before it
- The stream must be the same on every system. All decisions are made with integers, and of equal costs the first one wins
- Currently used: Intra_4x4, Intra_8x8, Intra_16x16, I_PCM, P_Skip and B_Skip, P and B macroblocks of 16x16, 16x8, 8x16 and 8x8, spatial direct prediction, motion by quarters of a sample, up to three reference pictures, the 8x8 transform, weights by the distance in time (implicit weighted prediction), the deblocking filter. Not used: weights that the stream states, a QP that varies within a picture

### 4.1 The order of the pictures

Pictures come in groups. The last picture of a group is encoded first, as a P picture. Then comes the one in the middle as a B picture, which is predicted from both sides, then the middle of each half, and so on. The nearer two pictures are to each other, the less is left to encode. Most pictures of a group have neighbours close by, and only few pictures have to be predicted from far away.

- How long a group is depends on how many reference pictures the level lets a decoder keep, at most 5. With 5 it has 16 pictures, with 4 it has 8, with 3 it has 4, with 2 it has 2, and with 1 there are no B pictures. For 1920x1080 at 30 pictures per second a decoder keeps 4
- A group ends early in front of a key frame and at the end. It then has fewer pictures and is halved in the same way
- **Groups follow the content.** A group also ends with the last picture before a cross-fade or a fade begins, and with the one that completes it. In the middle of a cross-fade a picture shows two scenes at once and is of little use as the end of a group. To see this, the encoder waits for two more pictures
- **The first picture of a new scene is a key frame**, if it has nothing in common with the one before. The caller gets it as one (`is_key`), and the interval of key frames counts from there. A flash of up to four pictures, a text that appears, a light that is switched on and fast motion are no new scene, also if each picture is shown two to four times
- A B picture is predicted with weights by the distance in time if that comes clearly closer to it than the plain mean. A second picture parameter set, which is otherwise the same, says so. Both sets are there for every request
- A picture that others are predicted from is encoded finer than those, because its faults are passed on. In a group of 16 the picture in the middle has QP + 2, those of the next halves + 3 and + 5, and the pictures that nothing is predicted from + 6. But this adds nothing above 46: small letters fade away there, which limited `--draw-subtitles` to a QP of about 42 instead of 48 (measured, twelve movies). Key frames have QP - 4
- A P picture can refer to the three nearest pictures in front of it, a B picture to two in front of it and one behind it, as far as the decoder has them
- If the decoder has as many pictures as it can keep, the one that is shown first leaves. The stream says so where a decoder would let go of another one by itself
- The encoder must compare the reference pictures that a decoder finds by the header of a picture with those that it meant, before it encodes the picture. If they differ, the work fails with `internal_error`

## 5. Verification

1. The encoder predicts later pictures from the picture that a decoder will have. It gets that picture from the prediction, the inverse transform and the deblocking filter of OMVA's decoder, so there is a single implementation of them
2. A component that writes a file must read it back, decode it, and compare the digest of every picture with the one that the encoder stated. If one differs, the component fails and leaves no file
3. An error that the encoder and the decoder share does not show in this comparison. Tests therefore let decoders that are not derived from OMVA read the streams: every sample must be the same
4. The picture is not the source: compression with loss changes it. How far it is from the source is reported (PSNR), and is no question of correctness

## 6. Errors

The codes are those of the error registry.

| Situation | code | category |
|---|---|---|
| Odd width or height, a rate of 0, a QP above 51, an interval of 0, planes of a wrong size | `invalid_request` | `invalid_argument` |
| A size outside 2x2 to 8192x8192, or one that no level allows at that rate | `dimensions_exceeded` | `unsupported` |

A level that does not fit 16 bits after scaling, or a macroblock of more than 3200 bits, is no error: the encoder writes such a macroblock without compression.

## 7. How decisions are made (informative)

- A choice costs its remaining difference, as the sum of magnitudes after a Hadamard transform of each 4x4 block, plus the bits it needs times a price. The price follows the step: √(0.85 · 2^((QP − 12) / 3)). The relation is widely published; the papers themselves could not be opened from here (§9)
- A macroblock is skipped if nothing of the residual would be left with the motion that a skipped macroblock has. After an inter macroblock is written, its bits are known. If the squared error of a skipped one is not greater than its own plus the price of these bits, it is taken back and skipped after all. Here a bit costs 0.85 · 2^((QP − 12) / 3) of squared error
- In a B picture each part of a macroblock takes the motion from the front, from behind, the mean of both, or the one that the decoder derives (direct prediction), whichever costs least
- Motion: from the predicted vector, no motion, the neighbours, the same place in the reference picture, and the path through the small copies (below), a hexagon moves to its best corner until none is better. Where much is left then, all places up to 12 samples to the side and 2 up and down are compared, because in a fine pattern that repeats itself, such as cloth, a place can be better than all around it and still be wrong. The further pictures of a list are searched like this only if it helped in the first one. Then a square, half samples, and quarter samples. The best shape in whole samples is refined next to the undivided macroblock
- Small copies: each picture is also kept at a quarter of its width and height. For each part of 32x32 samples they show how it came here from the picture in front, up to 28 samples in each direction. These steps, one after the other, lead to a reference picture up to 48 pictures away, where a last look corrects the sum. So something fast is found although no neighbour knows its motion
- Changes: the small copies also show how much a picture differs from the one before, as the mean difference of a sample without regard to motion. A change begins or ends where two differences in a row are at least twice as large as the two beside them and at least a quarter of a brightness step. After a flash the picture is again like the one before it, which is no end. A cut is a single difference as large as that beside the one after it and the four before it, if besides two thirds of what is in the picture cannot be predicted from the one before, even with motion and another brightness. In pictures of 127 movies (camera recordings and test clips) that follow each other this share was at most 24 %, and at most 63 % between pictures with seven others between them, except where black gave way to a picture. Between different movies it was above 60 % in nine of ten pairs
- Weights are used if they leave less than seven eighths of what the plain mean leaves, in the small copies and without motion. Used everywhere, they made two of ten movies 2 % larger, because the plain mean has less noise
- The levels of a block are those with the lowest cost, and not the nearest ones. For each coefficient the nearest level, the one below it, and 0 are possible. From the last coefficient to the first, the cheapest way to go on is kept for each state in which CABAC can be (8 of them). The bits of a symbol come from a table with the context variables as they are before the block. A bit costs 0.136 squared steps in the luma of inter macroblocks, 0.078 in the luma of intra macroblocks, and 0.102 in chroma. The first value follows from the price above. The others are lower, because with it SSIM and the colours became worse in the movies used for the choice
- The coefficients that stand for the mean of a block in Intra_16x16 and in chroma are rounded instead: they are cut off at a third of a step for intra and at a sixth for inter macroblocks
- Transform: an inter macroblock gets the 4x4 transform first. If that leaves no level, it stays. Otherwise the 8x8 transform is tried too, and the cheaper of the two is taken, by squared error and bits. An intra macroblock takes Intra_8x8 if its modes cost less than those of Intra_4x4. In P and B pictures this is only tried if Intra_4x4 costs less than everything else
- The steps of the QP and the length of the groups (§4.1) were chosen by the size at the same quality of ten movies, six of them made by formulas. Six more movies that were not used for it confirm the choice: files 18 to 28 % smaller than those of version 0.6, by three measures of quality. That pictures lower in the hierarchy should be coarser is widely published ([Schwarz, Marpe and Wiegand, 2006](https://publica.fraunhofer.de/handle/publica/353156)). Only the abstract could be read from here, so the steps do not come from there
- None of this can make a stream wrong. Whatever is chosen, the pictures are rebuilt from what is written, with the decoder's own functions, and the digest is taken from them. A bad choice costs bits, not correctness

## 8. Measurements

With ffmpeg 9.1 (libx264, 832x480, 24 pictures per second, 72 pictures, QP 22 to 37, PSNR of luma, Bjøntegaard's method), on two movies that are not in the repository. No constant of the encoder was adjusted to them:

| Beside | Movie 1 | Movie 2 |
|---|---|---|
| `-preset ultrafast` | 76 % fewer bits | 49 % fewer bits |
| `-preset medium -bf 0 -refs 1` | 33 % fewer bits | 17 % fewer bits |
| `-preset medium` | 27 % fewer bits | 24 % fewer bits |

- The four settings of `-qp` leave out what libx264 gains by dividing the bits within a picture. With libx264 as ffmpeg uses it by default, on six movies that are harder, the files are 0.6 to 1.2 times as large at the same quality (comparison-with-ffmpeg.md §4). CI measures this for every change. Version 0.6, without B pictures and with one reference picture, needed 1.2 to 2.9 times
- The 8x8 transform, the choice of the levels and the later decision to skip make files about 10 % smaller by PSNR and by SSIM and 17 % by VMAF than version 0.8, as the mean of movies that were not used for any choice. Encoding takes about 15 to 20 % longer
- Movies with cuts and cross-fades are where the groups that follow the content help, and the slides with text in §4 of the comparison are one of them. Ten movies were made for this from two scenes each: two lengths of cross-fades, a fade through black, two cuts, and a picture that fades in and out on top. Five of them were not used for any choice. They became 10 % smaller by each measure than with version 0.9. All other movies stayed the same within 0.4 %
- **What the comparison with libx264's defaults leaves open.** They aim at what the eye sees, which costs PSNR and SSIM (`-psy` and its adaptive quantisation). With `-x264-params psy=0`, which leaves out the former, and the six movies that were not used for any choice, the files are 9 % smaller by PSNR, 3 % larger by SSIM and 14 % smaller by VMAF. With `-preset slower` as well, they are level, 13 % larger and 9 % smaller. So by SSIM this encoder is behind
- **Behind: size** by one or two measures for things that pass each other and a zoom into fine detail (up to 1.1 times). One real movie that is not in the repository, in which a finely patterned belt moves fast, took 1.6 to 2.1 times until version 0.7. The search for motion stopped too early in the pattern (§7). Now it takes 0.80, 1.20 and 0.82 times by PSNR, SSIM and VMAF. A movie with many flashes took 1.10 and 1.20 times by PSNR and SSIM, and 0.94 times by VMAF
- **Speed.** On four processor cores (Intel Xeon) 180 to 880 pictures per second for the same two movies with QP 22 to 37, where libx264 reaches 250 to 470 with `medium` and the same QP. With fine quality and many details this encoder is behind: 1920x1080 made into 1280x720 takes 2.2 times the time of ffmpeg

## 9. What is not shown

- The text of H.264 could not be opened while this was written. The syntax and the limits of the levels rest on OMVA's decoder, on decoders not derived from it that read the streams, and on libx264, which states the same level for 133 combinations of size and rate
- The limits of a level for bit rate and buffer are not checked
- Players on devices have not been tried
- OpenH264 2.7.0, which confirmed the streams of version 0.6, is no witness for B pictures: in ffmpeg 9.1 it shows other samples than libx264 states for libx264's own streams with B pictures, and it stops with an error at some streams of this version. So only ffmpeg's decoder and Apple's (`tests/apple`) confirm this version
- H.264 is covered by patents in some countries. Before OMVA is sold, this has to be settled with a lawyer

## 10. Conformance

An encoder conforms if

1. every stream it returns is decoded by decoders of other origin to exactly the pictures whose digests it states, for each QP, for sizes that are and are not multiples of 16, for noise, flat pictures and motion,
2. it refuses each request of §6 before the first picture,
3. it writes the same bytes on Linux, macOS and Windows, and
4. sections encoded separately decode to the stated pictures when they follow each other.

`tests/encode/run_tests.py` lets ffmpeg 9.1's decoder show 37 streams and compares every sample. `tests/apple/run_tests.py` does the same with movies of convert and Apple's decoder, which does not derive from ffmpeg. The unit tests in `src/h264_encode.rs` cover the rest, among them a stream whose digest has to be the same on every system, and one that 1, 2, 3 and 8 threads encode.

## 11. Sound: AAC-LC

Sections 1, 5 and 9 apply to sound as well. This section states what differs.

### 11.1 Request

| Item | Type | Meaning |
|---|---|---|
| sample_rate | Integer | One of the 12 rates that AAC-LC has, 8000 to 96000 Hz (88200 and 64000 among them) |
| channels | 1 or 2 | One channel, or a left and a right one |
| bit_rate | Integer | Bits per second on average, of all channels together. At least 100 and at most 6144 bits for each channel of a frame of 1024 samples. At 48000 Hz that is 4688 to 288000 for each channel |

- The samples are real numbers with full scale at 1, handed over in parts of any length. The parts must not change the result: the same samples give the same bytes however they are divided
- A sample beyond 8 times full scale, or one that is no number, is an error. Samples between 1 and 8 are encoded as they are, because the decoder may return them, and whoever writes them into integers has to deal with them

### 11.2 Response

For each frame:

| Item | Meaning |
|---|---|
| data | The access unit: a `raw_data_block` with a single channel or a pair |
| played | The samples that every decoder plays for it, but for the rounding of its calculation (§11.4) |

- The AudioSpecificConfig can be had before the first frame. It states AAC-LC without extensions
- **The sound begins 1024 samples late.** The first frame of any AAC stream has nothing before it to overlap with. `PRIMING` states the number, and a component that writes a file must state it in the edit list, so that players leave these samples out
- There are as many frames as the sound needs, and one more. What the last one has behind the end of the sound is silence. A component must state the length of the sound as well
- Without samples there are no frames
- Sections of sound encoded separately **cannot** be joined yet. The frame at the seam would overlap with one that the other encoder has not seen. This needs a run-up of frames that are thrown away, and comes with the work on several processor cores

### 11.3 The stream

- All frames are complete in themselves, but for the overlap of the windows. No frame may have more than 6144 bits per channel
- The bit rate holds on average. A decoder keeps up to 6144 bits per channel in advance, so a difficult frame may have more bits if the frames before it had fewer. At the beginning this reserve is full. The stream therefore never has more bits than the rate allows plus this reserve
- Sound that needs fewer bits gets fewer. Silence takes 6 bytes a frame for two channels
- Currently used: long, start, short and stop windows with the sine form, groups of short windows, all codebooks, middle and side by band. Not used: the Kaiser-Bessel windows, temporal noise shaping, pulses, intensity stereo
- **Noise substitution is deliberately not used.** Each decoder makes other noise for it, so nobody could state what is played

### 11.4 Verification

1. The encoder must read each frame that it writes with OMVA's decoder, before it returns it. Every line of the spectrum must have exactly the value that the encoder meant. If one differs, or the frame is too large, the work fails with `mismatch`
2. `played` comes from that decoder
3. Unlike pictures, sound is decoded with real numbers, and the standard fixes no rounding. Decoders of other origin must play the same samples up to 0.000002 of full scale. Tests let ffmpeg read the streams
4. The stream must be the same on every system. All decisions use only operations whose result IEEE 754 fixes, in a fixed order

### 11.5 Errors

| Situation | code | category |
|---|---|---|
| A sample rate that AAC-LC does not have | `unsupported_sample_rate` | `unsupported_format` |
| More than 2 channels, or none | `unsupported_channel_config` | `unsupported_format` |
| A bit rate outside the limits of §11.1, channels with different numbers of samples, a sample beyond 8 times full scale or without a value | `invalid_request` | `invalid_argument` |
| A frame that does not say what the encoder meant | `mismatch` | `verification_failed` |

### 11.6 How decisions are made (informative)

- Noise that a band may have: the energy of the band and its neighbours, spread by 10 dB for each Bark upwards and 30 dB downwards, less 16 dB for noise and up to 24 dB for tones. What is a tone is told by how unequal the lines of the band are. Bands that are narrow compared with a Bark get less noise, because it costs few bits there
- A band is never called inaudible only because it is quiet, unless it is below -70 dB of full scale or, at 1 to 10 kHz, much lower still. Somebody may make the sound louder later
- If the bits are not enough, the fourth roots of the thresholds of all bands grow by the same amount. If that is still not enough, bands are left out
- An attack is a part of 128 samples that is 5 times as loud as what comes before it, without the low frequencies. It gets short windows, so that the noise does not begin before it
- Codebooks and sections are chosen by trying all of them, with the fewest bits for given values
- With fewer than 96 kbit/s for each channel, the highest frequencies are left out: from 20 kHz at 64 kbit/s, 14 kHz at 32 kbit/s, 8.5 kHz at 16 kbit/s
- As with pictures, a bad choice costs quality, not correctness

### 11.7 Measurements

Beside ffmpeg 9.1's encoder `aac`, on 7 sounds of 12 seconds (5 pieces of music, speech, effects). Six of them were not used to choose the constants above. Two measures of audible difference that do not come from OMVA are used, since neither of them alone is the ear: Zimtohrli 0.2.1 (a distance, less is better) and ViSQOL 3.8 (an estimated opinion from 1 to 5, more is better). Means:

| For each channel | Zimtohrli, OMVA / ffmpeg | ViSQOL, OMVA / ffmpeg |
|---|---|---|
| 48 kbit/s | 0.00071 / 0.00056 | 4.58 / 4.50 |
| 64 kbit/s | 0.00030 / 0.00031 | 4.63 / 4.66 |
| 96 kbit/s | 0.00008 / 0.00014 | 4.68 / 4.72 |

- The measures contradict each other at 48 and at 96 kbit/s. This does not show that one encoder is better than the other
- **Ahead: speed.** 108 seconds of stereo music at 128 kbit/s take 1.6 s of one processor core, where ffmpeg takes 2.7 s and 3.0 s of processor time (Intel Xeon). This includes reading every frame again
- **Behind:** ViSQOL sees less above about 14 kHz than in ffmpeg's sound at 64 and 96 kbit/s
- Nobody has compared the two by listening

### 11.8 What is not shown

- The text of ISO/IEC 14496-3 could not be opened while this was written. The syntax rests on OMVA's decoder, which was compared with other decoders on real files, and on decoders of other origin that read the streams
- The formulas of §11.6 for Bark (Traunmüller) and the threshold in quiet (Terhardt) are widely published. The papers, and 3GPP TS 26.403, which describes an encoder, could not be opened from here
- Whether a decoder of the smallest buffer is always kept from running empty rests on the rule of §11.3 and was not tried on devices
- A pure tone gets more noise than necessary. At 128,000 bits per second for two channels, a tone of 440 Hz is 37 dB above the noise, with ffmpeg 9.1's encoder 64 dB; for white noise it is the other way round, 7 against 5 dB. Listening was not tested. The windows of the other shape (Kaiser-Bessel) and a measure for how tonal a band is are not used yet
- Few bits change how loud noise is. Pink noise in one channel became 0.35 LU louder at 80,000 bits per second, and white noise in two channels differed by up to 1.9 LU at 64,000, depending on its volume. convert makes up for it (convert-spec.md §4.5), but not always. The step size of a band should be chosen so that its energy stays
- AAC is covered by patents in some countries. Before OMVA is sold, this has to be settled with a lawyer

### 11.9 Conformance

An encoder of sound conforms if

1. decoders of other origin play every stream as it states, up to the difference of §11.4, for each sample rate, one and two channels, the lowest and the highest bit rate, tones, noise, attacks, silence, samples beyond full scale, and sounds of 1, 1023, 1024 and 1025 samples,
2. it refuses each request of §11.5,
3. it writes the same bytes on Linux, macOS and Windows, and whatever the parts are in which it gets the samples, and
4. it keeps the bit rate as §11.3 states.

`tests/encode/run_tests.py` does this with 32 streams and ffmpeg 9.1's decoder. FAAD2 2.11.1, which does not derive from ffmpeg, played 15 streams of music, speech and test signals in the same way. The unit tests in `src/aac_encode.rs` cover the rest.

## Change History

| Version | Date | Content |
|---|---|---|
| 0.1-draft | 2026-12-25 | First version: H.264 |
| 0.2-draft | 2026-12-25 | §11 added: AAC-LC |
| 0.3-draft | 2026-12-25 | §3: the squared error of a picture, and key frames on demand. The stream states where the colour samples lie |
| 0.4-draft | 2026-12-25 | §3: the response has the luma samples of the picture that a decoder shows |
| 0.5-draft | 2026-12-25 | §3: pictures are encoded side by side on all processor cores. Measured again (§8) |
| 0.6-draft | 2026-12-26 | §8: size at the same quality beside ffmpeg's defaults |
| 0.7-draft | 2027-01-01 | B pictures in groups of up to 16 and up to three reference pictures (§4.1). The response comes in decoding order (§3). Measured again (§8) |
| 0.8-draft | 2027-01-01 | The search for motion finds what moves fast and what has a fine pattern (§7). Measured again (§8) |
| 0.9-draft | 2027-01-01 | High profile with the 8x8 transform and Intra_8x8 (§4). Levels are chosen by their cost, and macroblocks are skipped if their bits are not worth it (§7). Measured again (§8) |
| 0.10-draft | 2027-01-01 | Groups end where a cross-fade begins and ends, a new scene begins with a key frame, and B pictures use weights where they help (§4.1, §7). Beside libx264 without its adjustments for the eye (§8) |
