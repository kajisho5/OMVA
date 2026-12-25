# OMVA Overall Design (v0.3)

**Working name: OMVA** (Open Media Verification Architecture, decided by the owner on 2026-12-05 and put into use as a working name)
Repository: kajisho5/OMVA (public, created 2026-12-05)

Created 2026-12-05, revised to v0.3. The v0.3 revision, in response to a critical review by Fable (claude-fable-5) (omva-design-fable-review.md), re-aligned the philosophy and the final form on the premise of the owner's settled policy of "making ffmpeg completely a thing of the past."

## 1. Purpose and Positioning

- Final goal (decided by the owner on 2026-12-05): **to make ffmpeg completely a thing of the past**. Replace all of the roles that ffmpeg bears with an in-house implementation that is replaceable part by part, and create a "new ffmpeg" that AI can use without problems
- **Zero dependencies is the definition of the final form**: in its final form, OMVA does not use ffmpeg as a fallback for execution, as the reference for correctness in verification, or as an internal part. Using ffmpeg during the transition period is a "temporary scaffold with an expiry date," not a permanent design element (§7)
- Arrival is incremental, and at each stage a "completion where practical work runs" is marked off (for the time being, a state in which the majority of editing operations that AI actually uses can be run in-house)
- The starting point of the idea is eiviz (MikanseiLaboratory): rather than handling a huge general-purpose engine as-is, decompose it into small parts by role, and hold only what is needed in-house
- The existing ffmpeg-skill is "something that kept ffmpeg and decomposed the outside (operation and verification)." This plan is the story beyond that, of "gradually replacing the engine side with in-house implementations as well," and the two do not conflict (the interface can be shared)
- Market confirmation (2026-12-05): there are multiple video editing products that claim to be for AI, but without exception the engine inside remained FFmpeg. No attempt to rebuild the engine itself on the premise of AI could be confirmed, and this plan will fill that blank area

## 2. Philosophy

OMVA's criteria for judgment. When in doubt, return here.

### 2.1 Core Principles

1. **Measurement is truth, speculation is a hypothesis** — every operation begins from the measured values of probe. AI speculation is not used as input
2. **Operations are small, contracts are explicit** — 1 part = 1 responsibility. Explicitly state the types of the input and output (resolution, fps, codec, audio channels, etc.), and reject combinations that do not fit before execution
3. **Build verification into each part** — after execution, cross-check the expected values against the measured values, and stop if they diverge. Structurally prevent "thinking it was done"
4. **Return failures in structured form** — return unsupported / corrupted / type mismatch, etc., with cause classification attached, and speed up AI's retry decisions
5. **Treat codecs as "replaceable backends that follow the part's contract"** — decode / encode too are parts that follow OMVA's contract (types, verification, structured errors), and each can be replaced on its own. All of them are written for OMVA (§5)
6. **Do not call it complete unless everything is better than ffmpeg** (owner instruction, 2026-12-05) — for each part, merely "matching" in a cross-check against the equivalent ffmpeg function does not count as passing. The completion condition for that part is to measurably exceed it on at least 1 axis among accuracy, presence or absence of verification, manner of failure, speed, and size, and to not silently be inferior on the other axes (for how to measure, see §9)

### 2.2 How to View What Is Handled

6. **Materials are data, not files** — a file is merely a container. Handle the contents (streams, samples, times, metadata) as typed data, and do not leak the circumstances of the file format to AI
7. **Editing is a declaration, not a command** — receive "what is wanted," not "how to execute it," and make conversion into an execution plan the responsibility of the engine side. AI can concentrate on the accuracy of intent rather than the accuracy of procedure
8. **Do not break things, and make them reversible** — do not rewrite the input. Do not leave output that failed verification. Hold intermediate states in re-executable units, and make it possible to redo only the part that failed
9. **Handle things in units of meaning** — make it possible to refer to materials in units of meaning such as scenes, utterances, and intervals, rather than bytes or frame numbers. However, this is the role of the analysis parts (an extension of Stage 3), and is not included in the completion conditions for the engine body (to prevent scope runaway)
10. **Return the cost before execution** — estimate and return the cost of execution in advance, such as time, size, and whether or not re-encoding occurs. Implement this as the responsibility of the planning layer (§4)

### 2.3 Unifying Image: A Database for Video

The overall picture of OMVA is "a database for video."

- Data layer: a layer that measures materials and holds them as typed data (an evolved form of probe). When queried, measured values are returned
- Planning layer: a layer that receives declarations and converts them into combinations of parts (execution plans). This is the heart, and has substance as a part in §4
- Execution layer: the parts themselves. Replaceable, and each has a contract and verification

If ffmpeg is "a tool for executing commands," OMVA is "a foundation where, against data called materials, you query by declaration and results are returned with verification attached." This conversion is the substance of "easy for AI to use."

## 3. Efficiency Design (Working Backwards from ffmpeg's Nature)

ffmpeg's inefficiency comes from its origin (a single-function process premised on a human typing commands). OMVA makes the opposite the default.

1. **Eliminate the fixed cost of 1 job = 1 process** — make the parts such that they can be incorporated as a library. A single-binary CLI is a form of distribution, and the execution form of the parts is, properly, a library call (process startup is treated as a matter only when using the CLI)
2. **Make the copy path the default** — if not specified, ffmpeg leans toward full decode and re-encode. OMVA makes "do not touch the parts that are not changed" the default, and performs re-encoding only on the parts that have been declared
3. **Parallelize by time chunks (with boundary verification)** — do not premise serial processing; design the parts so that materials can be divided by time and processed in parallel. However, because chunk boundaries are a source of "silently shifting," cross-check verification of the boundaries is made mandatory, and operations that cannot be verified are not parallelized
4. **Reuse probe results** — pass measurement results between parts as a "passport," and do not repeat re-measurement of the same material. Also do not have round trips of intermediate files
5. **Re-execute failures per part** — do not redo everything because of a failure in 1 place. This becomes possible precisely because verification exists for each part
6. **Premise GPU and hardware** — but do not over-premise them. Because the execution environment of AI agents may have containers / CI without GPUs as its main battleground, include in the contract a two-tier structure for backends of "use HW if there is HW, and if not, fall back to the CPU path" (§5)

## 4. Overall Structure (List of Parts)

All parts operate in a common flow: **probe at the entrance (measurement) → execute with the measured values → probe at the exit (cross-check and verification)**.

| Stage | Part | Role | Implementation policy / state |
|---|---|---|---|
| Stage 0 | Measurement of track record | Put opt-in usage logging into the ffmpeg-skill side, and collect track-record data by operation | The foundation for priorities and progress indicators. Because "decide by track record" does not hold without data, place this first |
| Stage 1 | Read (probe) | Return the measured values of materials in JSON/XML/CSV | In-house parsing of container headers. **v1.1 complete** (matches ffprobe on 51/51 items) |
| Foundation | Decode | Return compressed video and audio to pixels and waveforms | A dependency that each stage from Stage 2 onward implicitly premises; explicitly state it as a foundation rather than hiding it behind the stages. Make the backend replaceable under the policy in §5 |
| Stage 2 | Cut / Extract | Cutting out by time specification, audio extraction, concatenation, stream copy | No re-encoding. remux **v1 complete** (matches ffmpeg -c copy on all fields, framemd5 matches on all). cut is in production. Decoding can begin only at a key frame, so what lies between it and the requested start stays in the file, hidden by the edit list. The report must always state the measured start and how much is hidden (to prevent reproduction of "silently shifting") |
| Stage 3 | Measure / Adjust | Loudness measurement and normalization, detection of black frames and silent intervals | Explicitly state that this is a stage that depends on the decode foundation. Line up the verification family here, and use it also for post-hoc verification of other stages |
| Stage 4 | Convert | Resize, crop, fps conversion, format conversion, subtitle processing | Pixel conversion is GPU-first. Encoding follows the backend policy in §5. **Subtitles are the area of greatest external pain, and are placed at the head of this stage** |
| Cross-cutting | Planning | Receive declarations, and return combinations of parts and cost estimates | The heart in §2.3. Have substance as a part, and make it verifiable on its own |
| Cross-cutting | Write out (mux) | Wrap correctly into containers such as MP4 | The foundation is complete with remux. Develop in pair with probe's parser |
| Cross-cutting | Verification | At the exit of each part, cross-check expected values against measured values | Three-layer structure (§6.5). Reuse of probe is merely its first layer |

Formats supported: for the time being MP4/MOV, MP3, WAV. Explicitly state subtitles (embedded and external) as a target of Stage 4.

## 5. Technical Policy (Codecs and Backends)

- Language: Rust (single binary, strong types, can minimize external dependencies. probe v1 has been proven with zero external crates and 557KB)
- **Systems** (decided by the owner on 2026-12-24): every component runs on Linux, macOS and Windows. The same input bytes and the same arguments give the same output files, the same report, the same error and the same exit code on each of them, byte for byte. Only what an error quotes from a message of the system may differ. The automated tests run on all three systems and compare what every component writes
- **What affects a result must not come from the system.** In particular, the mathematical functions of the standard library (sin, pow, log10 and others) are those of the system, and their last digits differ: until this was corrected, 4 of 529,200 decoded samples were one step higher or lower on macOS than on Linux. OMVA has functions of its own, made only of operations whose result IEEE 754 fixes (addition, subtraction, multiplication, division, square root)
- **Contracts and proofs** (decided by the owner on 2026-12-24): OMVA stays in Rust and follows the ideas of Rattle, Anthropic's language for proven programs, as far as that is possible. Rattle itself supports only x86-64 Linux and is not meant for production. Functions on which others depend state what they guarantee, and a program proves it. [Contracts and Proofs](contracts-and-proofs.md) lists what is proven, what is only tested, what is trusted, and which holes are known
- **Backend policy** (owner's decision, 2026-12-25): decode / encode are backend parts that follow OMVA's contract, and **all of them are written for OMVA**. No existing library is taken in: not ffmpeg / libav, and no other codec library either. Until version 0.3 of this design, OS foundations (VideoToolbox / Media Foundation, etc.) and hardware (NVENC, etc.) were the first candidates. With them the result would depend on the system, which contradicts the rule above that every system writes the same bytes
- **Where ideas may come from**: standards, papers, published descriptions and measurements of other projects. The source code of other codecs is not opened. Where an idea comes from is written down with its source. That another project states a speed is no fact before it has been measured here
- **Order of the work** (owner's decision, 2026-12-25): the whole first. The smallest set of parts with which one job runs from beginning to end without ffmpeg (cut, join, level the sound, add subtitles) comes before the quality of each part. After that: compression (size at the same quality), speed and memory, further formats, planning. Correctness is not postponed: each encoder reads back what it wrote ([encode backend specification](encode-spec.md) §5)
- Hardware may be added later as a further backend that is chosen explicitly and named in the report. The CPU path stays complete without it
- Handle patents and licenses (codec patents, rights in specification documents) together with the standardization in §8, and explicitly state for each part "on top of which rights it rides"
- Complete locally (offline operation, no API key required). Do not make it a hosted service

## 6. What Can Be Taken in Now from ffmpeg-skill (Not Code, but Ways of Thinking)

OMVA is made from zero. The code of ffmpeg-skill is not ported. What is taken in is the "ways of thinking" obtained from operating ffmpeg-skill.

1. **The discipline of VDC (Verification-Driven Coding) itself** — have a machine-readable contract for each operation, and verify after execution. Including trying whether a defect can be planted and detected (seeded-defect probing). OMVA's "built-in verification" is a repurposing of this discipline to the engine
2. **The idea of defining operations by contract** — the idea held by ffmpeg-skill's internal foundation (_contract.py) of "declaring the premises of the input and the guarantees of the output, and stopping before execution if they do not match." Place this at the center of OMVA as the type of the parts
3. **How operations are divided (the taxonomy of the 42 tools)** — which operations the editing that AI actually does decomposes into can only be known from actual operation. The inventory of the 42 tools (Read 8 / Measure and Adjust 6 / Cut and Extract 2 / Write Out 3 / Convert 22 / Execution Foundation 1) becomes the track-record-side backing for OMVA's list of parts
4. **Taxonomy of failures** — failures that repeatedly occurred in external reports are aggregated into 3 types: "silently dropping (loss of the second audio track)," "silently shifting (start position 21ms)," and "silently stopping (hang)." Eliminating "silently" structurally is the starting point of OMVA's error design, and failures are returned with classification attached. Include hang countermeasures (timeout, monitoring, cancellation) in the contract of the parts
5. **Three-layering of verification** (added in the Fable review) — (1) Self-verification: cross-check by in-house probe (2) Specification verification: cross-check against expected values derived from primary standards (ISO BMFF, etc.) (3) Differential verification: comparison with an independent implementation. The differential counterpart during the transition period may be ffmpeg, but that is as a "detector of differences," not as a "reference for correctness," and in the final form it is replaced with an independent test suite based on specifications. Do not let a common-cause failure, in which in-house probe and in-house mux share the same misreading of a specification, pass through (2) and (3)
6. **The idea of holding delivery specifications as data (but with care as to where it is placed)** — inherit the idea of holding specifications by platform as data and applying checks to them, but do not bake the specification data itself into the engine, because it rots. Place only the "interface for supplying specification data" in the contract
7. **How to hand things to AI** — use the way of making an "interface where AI is unlikely to cause accidents," such as safe defaults, overwrite protection, and confirmation before execution, in the interface design of the parts
8. **A test corpus of real things** — a collection of real examples of strange files and broken files is one of the greatest assets on the ffmpeg-skill side, and is brought into OMVA's tests as "real things," not code. Also introduce the discipline of fuzzing together with it for in-house parsers
9. **Decide priorities by track record** — decide the order of making things from usage track record and the distribution of external pain (concentrated on subtitle and cut accuracy). Include the collection of track-record data itself in the plan as Stage 0 (§4)

## 7. Migration Policy (The Relationship with ffmpeg Is Limited to a "Scaffold")

- Only during the transition period, operations for which there is no in-house part may fall back to ffmpeg. However, this is not the design of the completed form; it is a "scaffold" in which the fallback is removed, in order, from the operations for which parts have been lined up
- Unify the interface as seen from AI into 1, and do not make it be conscious of whether the back side is in-house or a scaffold
- Measure the progress of in-house implementation by "what proportion of operations with a track record could be processed in-house." At the point when this ratio becomes 100%, the scaffold is removed, and the zero dependencies in §1 are reached
- The positioning of ffmpeg in verification is the same, and is limited to a differential detector during the transition period (§6-5)

## 8. OMVA as a Standard

- OMVA is at the same time the name of the engine alone and the name of a specification. The engine is positioned as the "reference implementation" of the OMVA specification
- The basis for calling it a "standard" is not the number of people or corporate status, but that the following 3 points are all present: (1) the specification is public (2) anyone can implement and comply in accordance with it (3) there is a reference implementation. ffmpeg itself also started from 1 person
- What is published as a specification is the contract of the parts (types of input and output) and the type of verification. Make the standard the "promises to be kept," not the contents of the implementation
- Requirements for establishing it as a standard (added in the Fable review): a conformance test suite (a set of tests for claiming specification compliance) / rules for versioning of the specification and change management / explicit statement of references to primary standards (ISO BMFF, EBU R128, etc.) / the license and governance of the specification document (who can change it and how)
- Independence of semantics: place the final basis for "correctness" in the text of primary standards, not in matching ffprobe. Confirmation of matching is a means during the transition period, and is not the definition of the specification
- For the time being, it is made by 1 person. Publication of the specification is performed in order from the stages where the contracts of the parts have solidified through track record

## 9. Definition of the Completed Form

Completion of a stage (the arrival point for the time being):
- A single small binary, distributable with no external dependencies
- "Measurement → execution → verification" is built into all operations, and errors are returned classified
- The coverage range is the majority of AI's editing practice (track-record based)

How to measure completion (added in the Fable review):
- Do not use unmeasurable expressions such as "can be used without problems" or "the majority" as completion conditions. Define a suite of representative tasks (a set of editing tasks selected from track record), and measure by success rate, detection rate of verification, and the number of "silently" failures (zero is the condition)
- Per part, show "better than ffmpeg" in §2.1-6 by measurement: make matching in a cross-check the minimum condition, and record, for each part, the axis that was exceeded (for example: the accuracy of packet selection in cut, built-in verification in remux, structured errors at the time of failure)
- Concretization of the task suite is performed after the track-record data of Stage 0 has been lined up

Final form (the North Star):
- All of the roles that ffmpeg bears are lined up in-house as replaceable parts, and **dependence on ffmpeg is zero** (it is not used as execution, verification, or an internal part)
- Any part can be replaced and improved on its own, and AI can use it without problems without relying on speculation
- The form of a set of parts + 1 tool that bundles them (the same structure as eiviz's group of crates)

## 10. Undecided Matters

- Official name (OMVA is a working name. The official decision is separate)
- Finalization of format priorities (awaiting the track-record data of Stage 0)
- Timing for integrating the parts into a single binary + subcommands (after the name is finalized)
- Timing for starting publication of the specification (§8. The first target is likely probe's contract)
