# OMVA Overall Design Review (Fable)

This document is an English translation of a critical review by claude-fable-5, dated 2026-12-05. Subject: OMVA Overall Design v0.2 (video-editing-engine-overall-design.md).

# Review of OMVA Overall Design v0.2

## [Critical] 1. The definition of the final form has been made unreachable by the design's own principles

§2.1-5, "we do not hold codec implementations themselves," and §5, "we do not hold our own codec implementations for decoding/encoding," are in **direct contradiction** with §1, "replace ... all of ffmpeg's roles," §7, "the final form is bringing all roles in-house," and §9, "all of the roles ffmpeg carries ... are in place in-house." The core of ffmpeg's roles is libavcodec — that is, codec implementations themselves — and as long as that is not held, "bringing all roles in-house" will by definition never be reached. Hardware delegation fills in only some codecs and some platforms (see 3 below).

**Proposed fix**: Rewrite the North Star honestly. Define it not as "bringing all roles in-house" but as "treat codecs as abstracted backends (HW/OS/external libraries), and bring all other roles — parsing, planning, verification, and muxing — in-house." Or, if the final form is to include software codec integration (adopting dav1d and the like, or implementing them in-house), change §2.1-5 to "we do not hold them for the time being" and show at which stage the policy changes. At present, either the principles or the goal is lying.

## [Critical] 2. The absence of decoding capability has already destroyed Stage 2 and Stage 3 (an error in the ordering of the stages)

Decoding is not mentioned until Stage 4 (GPU delegation), but the stages before it require decoding across the board.

- **Stage 3**: Loudness measurement and normalization (EBU R128 and the like) require PCM. Measuring MP3/AAC in MP4 requires a decoder. Black-frame detection and silence detection also presuppose decoded data. In other words, Stage 3 is placed before Stage 4, yet it depends on a capability that first appears in Stage 4.
- **Stage 2**: For remux verification it proclaims "full framemd5 agreement," but computing framemd5 requires decoding. At present this is presumably computed with ffmpeg/ffprobe, and the design document does not make explicit that **the verification infrastructure depends on ffmpeg, the very thing to be replaced**. The moment ffmpeg is removed, this verification becomes irreproducible.
- **Stage 2 cut**: A cut without re-encoding can only be accurate at keyframe boundaries. While §6-4 lists "silently drifting (start position 21ms)" as one of the three failure types, the Stage 2 policy (no re-encoding) structurally reproduces exactly that 21ms drift. Smart cutting (re-encoding only the boundary GOP) requires both a decoder and an encoder, and this too depends on Stage 4.

**Proposed fix**: Explicitly carve out a "decoding delegation layer" as a cross-cutting component and place it before Stage 3 (even if it is a wrapper around OS/HW decoders, write the fact that it is delegation into the design). Define cut as a two-track contract: a "keyframe snap + structured return of the drift amount mode" and a "boundary re-encoding mode," and do not drift silently. Promote to an open issue the question of how to guarantee framemd5-equivalent verification without an in-house decoding path.

## [Critical] 3. Stage 4's HW delegation premise conflicts with "AI can use it without problems"

The main execution environments for AI agents are containers, CI, and headless servers without GPUs. NVENC assumes an NVIDIA GPU + driver, and VideoToolbox assumes macOS. In other words, **Stage 4 does not run precisely in this product's main assumed environment**. Furthermore:

- §5 and §9's "single binary, distributed with no external dependencies" cannot coexist with HW encoding that depends on drivers and OS frameworks. The definition of "no external dependencies" collapses.
- For audio codecs (AAC/Opus/MP3 encoding), there is no standard HW/OS delegation target on many platforms. The design document has no answer to how audio format conversion is to be achieved.
- If the software fallback is ffmpeg, §7's "hybrid is a waypoint" becomes a lie, and a permanent ffmpeg dependency remains.
- As something that touches codecs, the complete absence of any mention of the patent and licensing issues around H.264/HEVC is a deficiency for a plan that calls itself a "standard" (also related to §8).

**Proposed fix**: Build a platform × codec coverage matrix and decide in advance what to do for "combinations where no delegation target exists." Realistically, for headless Linux there is no choice but to integrate software codecs (external libraries), and that forces the policy revision in point 1.

## [Critical] 4. The planning layer, which calls itself "the heart," exists in neither the component list nor the roadmap

§2.3 calls the planning layer (declaration → execution plan conversion) "the heart," §2.2-7 sets out the principle "editing is declarations, not commands," and §2.2-10 promises "return the cost before execution." Yet in the component list in §4 there is **not a single row** corresponding to a planning layer or a cost estimator. Stages 1–4 are all execution-layer components, and it is undefined when and at which stage the declarative interface will be built, and which component will be responsible for execution plans and cost estimates. The current stage structure is a plan for "rebuilding ffmpeg's subcommands one by one," and it is structured so that something different from the "video version of a database" vision of §2.3 gets assembled.

Likewise, while §6-7 itself writes that "external pain is concentrated in subtitles and cuts," **subtitles appear nowhere in either the stage structure or the format list (§5: MP4/MOV, MP3, WAV)**. The biggest pain point has been left out of the plan.

**Proposed fix**: Put the declarative DSL / planning layer in the table as an independent stage (or a cross-cutting component), prototype the first 2–3 declarations (e.g., cut + concat) at the same time as Stage 2, and fix the shape of the contract early. Define cost estimation as a required method of each component contract. Add subtitles (at least mov_text / SRT muxing and extraction) to the stage structure.

## [Critical] 5. Verification is self-circular and cannot prevent "thinking it is done"

§4 writes "develop paired with probe's parser" and "reuse probe as-is as the verifier," but this is a structure in which **the writer and the verifier share the same understanding of the specification**, and it lets common-cause failures pass straight through (a misreading of the specification enters both the mux and probe, verification passes, but the file breaks in other players). Also, probe is "in-house parsing of container headers," and header-level matching cannot detect "silently drifting 21ms," "A/V sync drift," or "frame corruption." Against the promise of the principle in §2.1-3, "structurally prevent thinking it is done," the verifier's actual capability is insufficient.

**Proposed fix**: Split verification into three layers. (1) Header matching with the in-house probe, (2) permanently set up differential verification against independent implementations (ffprobe, MP4Box, real players) in CI, (3) a plan to bring sample-level verification (framemd5 equivalent) in-house. State explicitly that the seeded-defect probing of §6-1 will be used to measure "what your own verifier misses."

## [High] 6. While saying "decide by track record," it confesses that no track-record data exists

§6-3 and §6-7, "priorities are decided by track record," §7, "what fraction of operations with a track record could be processed in-house," §9, "the coverage range is the majority of AI's editing practice (track-record based)" — regarding the data that is the premise of all of these, §10 admits that "per-tool track-record data does not exist." In other words, all three of the priority-decision method, the progress metric, and the completion criterion stand on data that does not exist.

**Proposed fix**: State explicitly, as Stage 0 of the plan, that before the OMVA main body, usage telemetry (recording per-tool calls and failure classifications) will be put into ffmpeg-skill. Honestly write that, until then, the provisional ranking is grounded in the three failure types of §6-4 and external reports (subtitles and cuts).

## [High] 7. §9's definition of completion is unverifiable

"AI can use it without problems," "the majority of editing practice," and "without relying on guesswork" — none of these has a measurement method. For the completion definition of a plan that places verification-driven thinking at the core of its philosophy to itself not be verifiable is close to a self-contradiction.

**Proposed fix**: Define a task suite of N items derived from real agent logs, and replace it with numerical criteria such as "success rate X% on in-house paths, defect detection rate Y% by verification, seeded-defect detection rate Z%." Bring the "no external dependencies" of stage completion down to concrete environmental conditions as well, such as "runs in a Linux container without a GPU," taking point 3 into account.

## [High] 8. What §8's "standard" claim lacks

Three points (public, conformable, reference implementation) do not make something a standard. What is missing:

- **Conformance test suite**: "Can conform" is unverifiable if there is no conformance test. Merely publishing the text of the contracts makes claims of conformance each party's self-declaration.
- **Versioning and change management**: When a contract is changed later, what happens to implementations that already conform? There is no semver-equivalent policy.
- **Circularity of the source of truth**: As long as the basis for probe v1.1's correctness is "51/51 agreement with ffprobe," the semantics of the OMVA specification are effectively defined by ffmpeg's behavior. For a standard that replaces ffmpeg to take ffmpeg as the correct-answer system is circular, and a plan is needed to switch the source of truth, at some point, to conformance with primary standards such as ISO BMFF.
- **Relationship to existing standards**: The design document has no references at all to the primary standards it relies on, such as ISO/IEC 14496-12 and EBU R128.
- **Licensing and governance**: The license of the specification, the name (claiming a standard name while it is still a provisional name), and the handling of patents.

## [Medium] 9. Excesses and deficiencies in §6's inheritance

- **Omission: hang countermeasures**. While §6-4 lists "silently stopping" as one of the three types, there is no knowledge about timeouts, process monitoring, and cancellation (corresponding to the "execution infrastructure 1" among the 42 tools) in the inheritance list. Making it a library integration (§3-1) makes a hang drag in the calling process as well, so it becomes more serious, not less.
- **Omission: test corpus**. The actual "strange files and broken files" encountered in ffmpeg-skill operation should be the greatest asset, yet with only the declaration "code will not be ported," nothing is written about how the test assets will be handled. They should be ported as a regression corpus.
- **Omission: fuzzing discipline**. An in-house parser with "zero external crates" is itself an attack surface against malicious/corrupted input. The VDC inheritance should include constant fuzzing with cargo-fuzz and the like.
- **Suspected excess: delivery specification data (§6-5)**. Per-platform delivery specifications are a concern of the skill layer (operational knowledge), and baking them into the engine will rot the engine due to the difference in update frequency. Only the "supply interface" for expected verification values should be placed in the engine contract, and the data itself should be placed outside.

## [Medium] 10. The individual points of the efficiency design (§3) conflict with its own principles

- **§3-3 Time-chunk parallelism**: Chunk boundaries are bound by keyframes, GOPs, audio priming samples, and encoder delay. Naive time splitting → concatenation mass-produces exactly "silently drifting" at the boundaries. It gets worse with VFR material. It should be rewritten with the condition "includes the handling of boundaries in the contract."
- **§3-1 Library-ization vs §10 single binary + subcommands**: If the AI agent's entry point is CLI subcommands, the fixed cost of one process per job comes right back. Consistency between the distribution form and the efficiency claims needs to be achieved, whether by a resident (server/daemon) mode or language bindings.
- **Stage 2 concatenation**: Stream-copy concatenation presupposes that codec parameters match, and mismatched material cannot be concatenated without re-encoding (= Stage 4). If this constraint is not stated explicitly in the definition of Stage 2 "completion," the claim of completion will be overstated.

## [Medium] 11. "Units of meaning" (§2.2-9) is a seed of scope explosion

Scene detection is full decoding + analysis, and "utterances" are effectively ASR/VAD, requiring either bundling an ML model or an external dependency. It is fundamentally incompatible with the aesthetic of "557KB, zero external crates, offline single binary," yet there is no stage responsible for it, and it is disposed of with the single sentence that "an evolved form of probe will handle it." It should either be dropped from the principles or carved out as a separate layer (an indexer outside the engine).

## [Low] 12. Hygiene of market confirmation and decision-making

§1's market confirmation, final-goal decision, and repository creation are all on the same day, 2026-12-05, and the depth of investigation behind the strong assertion "FFmpeg without exception" is only one day's worth. Was the existence of the GStreamer family, commercial engines such as MainConcept, and browser/OS-native (WebCodecs, Media Foundation) bases confirmed? The conclusion may not change, but the "blank territory" claim should either raise the level of evidence presented or lower its tone.

---

**Summary**: The most dangerous things are that a contradiction is buried between the philosophy (§2) and the final form (§9), and that the core dependency of decoding capability is hidden from the stage structure. If Stages 2 and 3 proceed while these two are left as they are, it will inevitably land in the form of "calling itself an ffmpeg replacement while permanently holding ffmpeg as verifier, fallback, and correct-answer system." That in itself could stand as a product, but the current design document does not acknowledge that shape. What should be fixed first is not the implementation but the consistency of §1, §2.1-5, and §9.
