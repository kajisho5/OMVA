# OMVA Contracts and Proofs

| Item | Content |
|---|---|
| Document name | OMVA Contracts and Proofs |
| Version | 0.19-draft (2027-01-01) |
| Status | Draft |
| Scope | What functions of OMVA guarantee to each other, what of it is proven, and what is not |

## 1. Decision

The owner decided on 2026-12-24 that OMVA is written in Rust, runs on Linux, macOS and Windows, and follows [Rattle](https://github.com/anthropics/rattle), Anthropic's language for programs that are proven down to the machine code, as far as that is possible.

OMVA does not use Rattle itself. Its README (commit 3237c14 of 2026-12-17, read on 2026-12-24) gives two reasons:

- "We currently only support x86-64 Linux with no glibc."
- "AnTT and Rattle both have known holes, and there may be more. Please do not use either for production use cases."

The question is open again when Rattle supports the three systems and is meant for production. Until then its ideas are followed in Rust:

| Idea of Rattle | In OMVA |
|---|---|
| A function states what it guarantees, and its callers rely on nothing else | The comment of the function says it, and the proof beside the function states it exactly |
| The claim is checked by a program, not by its author | [Kani](https://github.com/model-checking/kani), a model checker for Rust, checks it for all inputs within stated limits |
| Every operation has to be shown to be harmless | Each proof also shows that nothing overflows, that no index lies outside and that nothing panics. The released programs check for overflows as well, and `unsafe` is forbidden |
| What is trusted and which holes are known is written down | §4 and §5 |

A proof of the executable itself is not possible in Rust. Two other checks take its place: every run that writes a file reads the file again and compares it with the plan, and the automated tests compare what each component writes on the three systems byte for byte.

## 2. Rules

1. A function on which others depend says in its comment what they can rely on, and has a proof in `mod proofs` of the same file. If the prover needs more than about a minute, a test takes the place of the proof, and §3.2 names the function.
2. The comment of a proof and §3.1 state for which inputs it holds. Every `kani::assume` and every fixed length is such a limit.
3. A claim is never weakened to make a proof pass. It changes only together with the specification behind it.
4. A new proof has to fail for a planted mistake before it counts.
5. Only stable features of Kani are used. Its function contracts are experimental. With them the proof of `read_box` did not end within 115 seconds, without them it takes 15 (Kani 0.69.0).

## 3. State

### 3.1 Proven

| Function | Claim | Inputs |
|---|---|---|
| `box_lengths` in `src/lib.rs` | A box that is returned has a complete header and does not reach behind its region. Any other box is refused | All |
| `read_box` in `src/lib.rs` | The box lies inside its region, and what follows it is at least 8 bytes further. So each scan of boxes ends | Data of less than 2⁴⁰ bytes, any bytes at any position, any region |
| `BitReader::read` in `src/bits.rs` | The value consists of the next bits in their order. If there are too few, there is an error and the position stays | Data of up to 10 bytes (8 are read at once), any position, any end, 0 to 32 bits |
| `BitWriter::put` in `src/bits.rs` | The bits of the value follow those written before, in their order. At most 7 bits are held back | All values and widths up to 32 bits, all bits that are held back |
| `moved` in `src/limiter.rs` | The 16 sums of a window that moves on are those of exact arithmetic, although the differences in between wrap around. They stay below 2⁶³ | All sums and values for which the results are less than 2⁶⁴; the bound for sample rates up to 768 kHz |
| `add`, `value_of` and `sample_of` in `src/scale.rs` | The sums of the scaler are those of exact arithmetic, although the additions do not look for an overflow, and the values between and behind the two passes fit their types | Weights whose magnitudes have a sum of at most twice the sum of the weights, in any number and order. The proof is by induction: one more product keeps the bound |
| `mix` in `src/lettering.rs` | A sample into which a letter is drawn is the one that §6.8 of the convert specification defines, although no step looks for an overflow of its 16 bits | All samples and colours, all covers of which the one of the letters is not above that of the border, and that not above 256 |
| `Header::read` in `src/mpeg_audio.rs` | A header that is accepted has a sample rate of the standard, 8 to 448 kbit/s, and a frame of 4 to 2881 bytes | All 2³² headers |
| `quantized` in `src/sound.rs` | A sample becomes the nearest step of 16 bits. Louder ones become ±32767, NaN becomes 0 | All 2³² samples |
| `largest_silent` in `src/measure/silence.rs` | A sample is not larger than this integer exactly if its amplitude is not larger than the threshold, as §2.2 of the silence specification compares them | All samples of 8, 16, 24 and 32 bits, all thresholds |
| `Stated::within` in `src/gapless.rs` | The recording that is returned is not empty, and the samples in front of it, in it and behind it are as many as `iTunSMPB` states. It is refused only if the numbers do not fit the media | All |
| `unit` in `src/picture.rs` | A NAL unit that is returned lies directly behind its length field, has the stated length and at least one byte, and ends within its sample. So each scan of a sample ends. It is refused only if it is empty or does not fit | All |
| `luma_normal`, `luma_strong`, `chroma_normal`, `chroma_strong` in `src/h264_deblock.rs` | The samples on both sides of an edge become those that the formulas of the standard give in exact arithmetic (8.7.2.2 to 8.7.2.4) | All samples, `alpha` and `beta`, and each `tC0` up to 25, the largest of the standard |
| `tap6` with `half`, `centre` and `average` in `src/h264_mc.rs` | A sample between two others, in the centre of four, or in the middle of two of these is the one that the standard defines (8.4.2.2.1), although the sums are kept in 16 bits | All samples. For `centre` all sums that six samples can have |
| `between` in `src/h264_mc.rs` | A chroma sample between four others is the one that the standard defines (8.4.2.2.2) | All samples and all 64 positions |
| `weight_one`, `weight_two`, `weight_two16` in `src/h264_mc.rs` | A sample with weights is the one that the standard defines (8.4.2.3). `narrow` lets no weights through to `weight_two16` that need more than 16 bits | All samples, weights and offsets of the standard, except for `weight_one` with a weight of 128, which the decoder never asks for |
| `decision`, `bypass`, `terminate` in `src/h264_cabac.rs` | The symbol, the context variable and the registers become those of the standard (9.3.3.2). codIOffset stays less than codIRange, and a decision takes at most 6 bits | All registers that keep to this, with 16 to 47 bits read ahead, and all context variables |
| `bin`, `bypass`, `terminate` of the `Writer` in `src/h264_cabac_write.rs` | The register of the arithmetic encoder never overflows, a carry into the bytes is at most 1, and codIRange stays between 256 and 510 | All registers that keep to this, and all context variables. That the reader gets every symbol back is tested, not proven |
| `forward_pass`, `hadamard_pass`, `magnitudes` in `src/h264_encode.rs`, `forward_pass` and `hadamard_pass` of 8 numbers in `src/h264_encode_large.rs` | 16 bits are enough for both passes of the transforms that the encoder uses, and the larger one of two magnitudes replaces the last step of the Hadamard transform | All differences of two samples in the first pass, and all numbers that can come out of it in the second |
| `Block::put` in `src/h264_transform.rs` | A coefficient is the one of the standard (8.5.12.1, 8.5.13.1), and its magnitude is added to the sum that says whether the block has to be checked | All levels, factors of 16 bits and quantisation parameters. Coefficients of more than 32 bits are cut off, but the sum is not |
| `pass4`, `pass8` in `src/h264_transform.rs` | Nothing overflows in a pass of the transforms, because three more bits are enough for its results. `pass4` gives what the standard defines (8.5.12.2) | All numbers of up to 18 bits and a sign. The decoder lets only 16 bits in |

### 3.2 Only tested

Everything else is only tested. Much depends on these parts:

| Part | Why there is no proof, and what takes its place |
|---|---|
| Conversion between timescales (`rescale` and `Clock` in `src/movie.rs`) | The division of 128-bit numbers is too hard for the prover. A test tries all small numbers, and larger ones take the same steps. The comment says why nothing overflows |
| The picture on the screen at a time (`last_tick` in `src/decimal.rs`, `shown_by` in `src/movie.rs`) | The same division, and tables of any length. A test compares each result with the definition, a search through all pictures, for 56 combinations of samples and edit lists in two clocks, one tick in front of, at and behind each beginning and end |
| Configuration of the AAC decoder (`src/sample_entry.rs`) | For 6 bytes the proof ends only with a bit reader that is written for it, after 88 seconds, and for 16 bytes not at all. Tests read configurations of several encoders and damaged ones |
| Which samples the decoder of H.264 filters and predicts, and from where (the rest of `src/h264_deblock.rs`, `src/h264_mc.rs` and `src/h264_transform.rs`, and `src/h264_pred.rs`) | Whole blocks and edges at once are too large for the prover. Tests compare them with the definition for one sample or one block, for every size and position |
| The check of blocks for numbers beyond 16 bits (`Block::finish` in `src/h264_transform.rs`) | It leaves out blocks whose coefficients have a small sum. That no result exceeds a bound given by this sum is too hard for the prover. Tests derive the bound from the matrix of the transform, and compare the check with the definition, also for blocks that are made to lie at the limit |
| Values of the true peak that are not calculated (`TruePeak` in `src/measure/loudness.rs`) | Sums of 32 products of real numbers are too hard for the prover. The bound is derived in the loudness specification (§2.2.1). Tests show that samples can reach it, but not exceed it, and compare the result with the formula, to the last bit |
| That a limited sound has no peak above the ceiling (`src/limiter.rs`) | The envelope is a mean of minima over windows of any length, and the interpolation a sum of real numbers. Tests compare the envelope with its definition, and measure the true peak of noise, tones and single samples. convert measures every result, and what the limiter did |
| That the weights of the scaler keep to the bound of the proof, and that the fast sums are those that the specification defines (`src/scale.rs`) | The weights come from sines and cosines. `Axis::new` adds up the magnitudes of each set of weights and refuses the work if one is above the bound. A test compares the fast form with the plain one for 400 random pairs of sizes, with random samples and with the darkest and brightest ones alone |
| How much of a sample a letter covers (`src/raster.rs`), and that a cover keeps to the bound of the proof | Outlines of any length, and places that are real numbers. Tests compare the cover with the plain form and with the winding number of single points. The cover of letters is a part of that of the border because the same crossings are counted for both |
| Fonts (`src/font.rs`, `src/cff.rs`) | Tables of any size that refer to each other, and glyphs that are programs. Every access looks for the end of its table, and a glyph has a limit for its steps. Tests read fonts that are built table by table, each operator beside what it stands for, and thousands of damaged fonts |
| Silent segments (`Runs` and `Gaps` in `src/measure/silence.rs`), blocks and windows of loudness (`Energy` in `src/measure/loudness.rs`) | Sounds of any length. Each run finds the segments in two ways that have nothing in common, and compares them. Tests compare all of them with the definitions |
| Movie model, the rest of the decoders, chunks of WAV | Too large for one proof, and not yet divided into functions that can be proven one by one. Tests use known signals, files of other programs and damaged files |
| Sound that several threads decode (`in_order` in `src/parallel.rs`, `decode_with` in `src/sound.rs`) | Kani does not support threads. The results are handed on by one thread, in the order of the work. Tests compare one thread with several, for different divisions of files with pauses, missing data and damage |
| Pictures of H.264 that several threads decode (`side_by_side` in `src/h264.rs`, `RefPic` and `Publisher` in `src/h264_dpb.rs`, `request` in `src/measure/black.rs`) | The same. A picture waits only for pictures in front of it, threads take the pictures in decoding order, and a picture that fails says so to those that wait. Tests compare one thread with several, also for damaged streams and for pictures that refer to rows far below their own |
| The levels that the H.264 encoder chooses (`choose` in `src/h264_cabac_choose.rs`) | A search over whole blocks. A test compares it with every combination of levels for short blocks. A wrong choice costs bits and is not an error: what is written is rebuilt with the decoder's functions |
| Pictures of H.264 that several threads encode (`side_by_side` in `src/h264_encode.rs`) | The same, with the reference pictures of the decoder. A test compares one thread with several, byte by byte, also if a picture fails |
| Which reference pictures a decoder has for a picture of the H.264 encoder (`src/h264_encode_order.rs`) | Lists that change with every picture. Each run lets the decoder's own functions find the pictures by the header, and fails if they are not those that were meant. A test plays a decoder that has no more room than the stream states, for each size of its buffer and 200 orders with groups of all lengths: it has room for every picture, and shows them in the right order |
| Where the H.264 encoder ends a group, begins a scene and uses weights (`src/h264_encode_scene.rs`) | Its decisions are comparisons of sums over whole pictures. Tests show it cuts, cross-fades, fades from black, flashes, motion, repeated pictures, noise, a change of light and something that appears. A wrong decision costs bits and is not an error |
| Transforms of the AAC decoder (`src/imdct.rs`) | Sums of many products of real numbers are too hard for the prover. A test compares every sample with the definition in ISO/IEC 14496-3 |
| AAC encoder (`src/aac_encode.rs`) | Its decisions are calculations with real numbers and searches through bands. Each run reads every frame that it writes with the decoder, and compares every line with what was meant. So a wrong decision costs quality only |
| That no two agents get the same section of a job, and that no result is lost (`src/job.rs`) | Threads, programs and the drive are no part of a proof. All rules are functions of the names of the files, and a name is given only once. A test plays 3,000 random jobs with up to five agents that act on what they saw some time ago, others put an event between two steps of an agent, and others run eight threads and five programs on one folder |
| Writing of files | Each run checks its own output |

## 4. What Is Trusted

- The Rust compiler, its standard library, the operating system and the processor.
- Kani, and CBMC behind it.
- The claims. A proof shows that a function does what the claim says, not that the claim is what a standard means. That rests on the specifications of the components, and on tests with known signals and with implementations that do not descend from each other.

## 5. Known Holes

- If the system refuses memory, the process ends without a structured error.
- The same happens if the stack is too small.
- A process that is stopped from outside leaves its temporary file behind. On a file system without hard links it can leave an empty file with the name of the output (movie-model-spec.md §5.6).
- The proofs hold for systems with 64 bits.
- Kani does not check code that runs in several threads, as in the H.264 decoder and encoder and in the detection of black pictures. Rust excludes data races there, but not that threads wait for each other forever.

## 6. How to Run the Proofs

```sh
cargo install --locked kani-verifier@0.69.0
cargo kani setup
cargo kani
```

This works on Linux and macOS. The automated tests do the same on Linux for every change.

## 7. Change History

- 0.19-draft (2027-01-01): Where the H.264 encoder ends a group or begins a scene is in §3.2
- 0.18-draft (2027-01-01): The transforms of 8x8 of the H.264 encoder are in §3.1, and its choice of levels in §3.2
- 0.17-draft (2027-01-01): The order of the pictures of the H.264 encoder is in §3.2
- 0.16-draft (2026-12-26): The division of a job among several agents is in §3.2
- 0.15-draft (2026-12-25): The transforms of the H.264 encoder are in §3.1
- 0.14-draft (2026-12-25): The threads that encode pictures side by side are in §3.2
- 0.13-draft (2026-12-25): The mixture of letters and pictures is in §3.1, the cover of the letters and the fonts in §3.2
- 0.12-draft (2026-12-25): The sums of the scaler are in §3.1, its weights in §3.2
- 0.11-draft (2026-12-25): The sums of the limiter are in §3.1, its result in §3.2
- 0.10-draft (2026-12-25): The writing of bits is in §3.1, the AAC encoder in §3.2
- 0.9-draft (2026-12-25): The arithmetic encoder of H.264 is in §3.1
- 0.8-draft (2026-12-25): The threads that decode pictures side by side are in §3.2
- 0.7-draft (2026-12-25): The arithmetic decoder, the scaling of levels and the passes of the transforms of H.264 are in §3.1
- 0.6-draft (2026-12-25): The threads that decode sound and the transforms of AAC are in §3.2
- 0.5-draft (2026-12-25): The comparison with the threshold of silence is in §3.1, and the measurement of sound in §3.2. No component needs memory in proportion to the length of the sound any more (§5)
- 0.4-draft (2026-12-25): The filters at the edges of blocks and the prediction of samples in H.264 are in §3.1
- 0.3-draft (2026-12-24): §3.1 has the proof for the NAL units of a sample. §3.2 names the picture on the screen
- 0.2-draft (2026-12-24): §3.1 has the proof for `iTunSMPB`
- 0.1-draft (2026-12-24): First version
