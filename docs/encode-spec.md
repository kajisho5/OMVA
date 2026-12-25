# OMVA Encode Backend Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA Encode Backend Contract Specification |
| Version | 0.1-draft (2026-12-25) |
| Status | **Draft, unpublished**. The first contract for encoders. It covers H.264. AAC follows in the next version |
| Reference implementation | `src/h264_encode.rs` with `src/h264_cabac_write.rs`: H.264 Main profile, pure Rust, without external crates |
| Primary standard references | ITU-T H.264 / ISO/IEC 14496-10 (the syntax and the decoding process that a stream has to follow), ISO/IEC 14496-15 (the length in front of a NAL unit) |
| Referenced specifications | Video decode backend specification 0.10 (configuration record, access unit, the decoding process), contracts and proofs 0.9 |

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
| qp | 0 to 51 | The quantisation parameter of the pictures between key frames. 0 is the finest. 6 more double the step |
| key_interval | Integer, at least 1 | There is a key frame at least every so many pictures |
| color | as in the decode backend specification §6.2 | What the samples mean. The encoder states it in the stream and changes no sample because of it |
| sample_aspect | Two integers, optional | The shape of a sample |

- The pictures are 8-bit 4:2:0, handed over one after the other in the order in which they are shown: three planes without gaps between the rows
- The request must be checked as a whole before the first picture is encoded. What cannot be carried out is an error at that moment and not after minutes of work
- Outside the display area, up to the next multiple of 16, the encoder repeats the last column and the last row. The stream states the display area by cropping

## 3. Response

For each picture, before the next one is handed over:

| Item | Meaning |
|---|---|
| data | The access unit. Its NAL units each follow their length in 4 bytes |
| is_key | Whether it is a key frame. A key frame is an IDR picture, and no later picture refers to anything before it |
| digest | The digest of the display area of the picture that every decoder shows (§5) |

The configuration record with the parameter sets can be had before the first picture. The parameter sets are there and nowhere else.

**Sections can be joined.** The parameter sets must depend on the request alone and not on the pictures, and the first picture is a key frame. So several workers can encode sections of a movie at the same time, and the sections follow each other in one track without being encoded again.

- Two key frames in a row must differ in `idr_pic_id` (§7.4.3 of H.264), also where two sections meet. So an encoder is told which section it encodes, counted from 0. The first key frame of a section has the number 0 or 1, in turn from section to section, and the ones after it have 2 and 3 in turn

## 4. The stream

- Main profile (77) with constraint_set1_flag, progressive, one slice per picture, CABAC
- The level is the first one of Table A-1 whose limits for macroblocks per second, macroblocks per picture, width, height and reference pictures are kept. The limit for the bit rate is **not** looked at, because the rate is not known in advance. Vertical motion keeps to what the level allows
- Pictures are shown in the order in which they are decoded (`pic_order_cnt_type` 2), and the stream states that nothing has to be reordered. A file needs no composition offsets, and a player shows each picture as soon as it has it
- Each picture is predicted from the one before at most. A picture refers to nothing before its key frame
- The stream must be the same on every system. All decisions are made with integers, and of equal costs the first one wins
- Currently used: Intra_4x4, Intra_16x16, I_PCM, P_Skip, P macroblocks of 16x16, 16x8, 8x16 and 8x8, motion by quarters of a sample, the deblocking filter. Not used: B pictures, more than one reference picture, weighted prediction, the 8x8 transform, a QP that varies within a picture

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
- A macroblock is skipped if nothing of the residual would be left with the motion that a skipped macroblock has
- Motion: from the predicted vector, no motion, the neighbours, and the same place in the picture before, a hexagon moves to its best corner until none is better. Then a square, half samples, and quarter samples. The best shape in whole samples is refined next to the undivided macroblock
- Quantisation cuts off at a third of a step for intra and at a sixth for inter macroblocks
- Key frames get a QP that is 3 lower, since every later picture depends on them
- None of this can make a stream wrong. Whatever is chosen, the pictures are rebuilt from what is written, with the decoder's own functions, and the digest is taken from them. A bad choice costs bits, not correctness

## 8. Measurements

With ffmpeg 9.1 (libx264, single reference, 832x480, 24 pictures per second, 72 pictures, QP 22 to 37, PSNR of luma, Bjøntegaard's method), on two movies that are not in the repository. No constant of the encoder was adjusted to them:

| Beside | Movie 1 | Movie 2 |
|---|---|---|
| `-preset ultrafast` | 57 % fewer bits | 34 % fewer bits |
| `-preset medium -bf 0 -refs 1` | 17 % more bits | 7 % more bits |
| `-preset medium` | 29 % more bits | 1 % fewer bits |

- **Behind: speed.** One picture after the other on one processor core: about 55 to 200 pictures per second at this size, where libx264 on four cores reaches 160 to 460 with `medium`
- **Behind: size** against `medium`. What is missing is listed in §4

## 9. What is not shown

- The text of H.264 could not be opened while this was written. The syntax and the limits of the levels rest on OMVA's decoder, on decoders not derived from it that read the streams, and on libx264, which states the same level for 133 combinations of size and rate
- The limits of a level for bit rate and buffer are not checked
- Players on devices have not been tried
- H.264 is covered by patents in some countries. Before OMVA is sold, this has to be settled with a lawyer

## 10. Conformance

An encoder conforms if

1. every stream it returns is decoded by decoders of other origin to exactly the pictures whose digests it states, for each QP, for sizes that are and are not multiples of 16, for noise, flat pictures and motion,
2. it refuses each request of §6 before the first picture,
3. it writes the same bytes on Linux, macOS and Windows, and
4. sections encoded separately decode to the stated pictures when they follow each other.

`tests/encode/run_tests.py` lets another decoder show 28 streams and compares every sample. It passes with ffmpeg 9.1's own decoder and with OpenH264 2.7.0, which does not derive from ffmpeg. The unit tests in `src/h264_encode.rs` cover the rest, among them a stream whose digest has to be the same on every system.

## Change History

| Version | Date | Content |
|---|---|---|
| 0.1-draft | 2026-12-25 | First version: H.264 |
