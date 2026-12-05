# OMVA Roadmap (Fable)

Created on 2026-12-05 by claude-fable-5. Basis: the OMVA overall design v0.3 (video-editing-engine-overall-design.md) and the state of progress as of 2026-12-05.

# OMVA Roadmap

This document defines the phased plan for OMVA (Open Media Verification Architecture, provisional name). Its basis is the overall design v0.3 (docs/design.md), and this document makes concrete the design's "when, what, and in what order."

---

## 1. Purpose and North Star

### Ultimate Goal

**Make ffmpeg completely a thing of the past.** Replace every role that ffmpeg plays with our own implementation that can be swapped out component by component, and create a "new ffmpeg" that AI can use without relying on guesswork.

### North Star (Definition of the Final Form)

- **Zero dependence on ffmpeg**. It is not used as an execution fallback, as the reference for correct verification results, or as an internal component
- Every component can be replaced and improved on its own, every operation has "measure -> execute -> verify" built in, and errors are returned classified
- The form is: a set of components + a single tool that bundles them together
- Using ffmpeg during the transition period is a "temporary scaffold with an expiry date," not a permanent design element

### Discipline for Completion

- **Nothing counts as complete unless it is better than ffmpeg in every respect**. For each component, merely "matching" ffmpeg's equivalent function in a cross-check is not a pass. The completion condition is: measurably exceed ffmpeg on at least one of the axes of accuracy, presence or absence of verification, failure behavior, speed, and size, and do not silently fall behind on any other axis
- Do not use unmeasurable expressions such as "usable without problems" or "most" as completion conditions (for how to measure, see §6)

### Overall Picture: A Database for Video

```mermaid
flowchart TB
    AI["AI Agent"]

    subgraph L1["Data Layer — Measures source material and holds it as typed data"]
        MAT["Source files"]
        PROBE["probe — Measurement"]
        PASS["Passport — Typed measured values reused between components"]
        MAT --> PROBE --> PASS
    end

    subgraph L2["Planning Layer — The heart"]
        DECL["Declaration — What is wanted"]
        PLANNER["Planning component"]
        PLAN["Execution plan + cost estimate (time, size, whether re-encoding is needed)"]
        DECL --> PLANNER --> PLAN
    end

    subgraph L3["Execution Layer — Replaceable components with contracts and verification"]
        PARTS["Component set — cut / remux / extract / join / conversion, and others"]
        BE["Backends — OS foundations / HW / our own implementations (ffmpeg-based ones are not included)"]
        VERIF["Verification — Three layers (self, specification, differential)"]
        PARTS --> BE
        PARTS --> VERIF
    end

    AI -->|Declaration| DECL
    PASS --> PLANNER
    PLAN --> PARTS
    VERIF -->|Result with verification / structured error| AI
```

If ffmpeg is "a tool that executes commands," OMVA is "a foundation where, against data called source material, you query by declaration and results come back with verification."

---

## 2. Current Position (as of 2026-12-05)

| Stage / Component | Status | Measured results |
|---|---|---|
| Stage 1 probe | **v1.1 complete** | Our own parsing of MP4/MOV, MP3, and WAV. Matches ffprobe on 51/51 items. Rust, zero external crates, single binary of 557KB. JSON/XML/CSV output. Structured errors (with classification, JSON on stderr) |
| Stage 2 remux | **v1 complete** | Built-in verification 16/16. Matches ffmpeg -c copy on all fields, down to file size. All 731 frames match by framemd5. Preserves 2 audio tracks. Files containing subtitles are rejected with a structured error. faststart ON by default |
| Stage 2 cut | **v1 complete** | All 35 tests pass. Against a request of 3.2s, the report explicitly states actual_start=3.0s (keyframe boundary), eliminating "silently shifting." The 120 frames of the relevant segment match completely by framemd5. Newly established the invalid_argument classification |
| Stage 2 extract | **v1 complete** | All 37 tests pass. The output of 432 packets matches the input and ffmpeg's extracted output completely. With multiple audio tracks, the extracted track is explicitly stated (selectable with --track). Specifications that require decoding produce a structured error |
| Stage 2 join | **v1 complete** | Upon rejoining, 300 frames match the original completely and in order, and continuity of boundary timestamps is confirmed. Parameter mismatches produce a structured error with a reason |
| Cross-cutting mux | **Foundation complete** | The foundation has already been implemented in remux (paired with probe's parser) |
| Stage 0 / foundation decoding / Stage 3 / Stage 4 / cross-cutting (planning, three-layer verification) | Not started to design only | Regarding the decoding foundation, the groundwork is complete up to the assessment that "for audio, our own implementation is realistic (the MP3 patents have expired, and AAC is on the scale of several thousand to 10,000 lines), and for video, going OS/HW backend first is the realistic solution." Backend selection is undecided |

Other assets:

- Repository: GitHub kajisho5/OMVA (public, MIT license). The design documents, inventory, and Fable reviews are stored in docs/
- The test fixtures (about 7.3MB, 16 files) are stored on Google Drive. The test scripts are in the repository and are reproducible
- The implementation pattern is established: for each component with a fixed specification, implementation code is generated via the Anthropic API, and the human side performs application, building, testing, and cross-checking against ffmpeg. Zero external crates and std only are the default. If verification does not match, the output file is not left behind

---

## 3. Plan by Stage

### Stage Dependency Diagram

```mermaid
flowchart TD
    S0["Stage 0 Measuring track record"]
    S1["Stage 1 Reading probe — ✅ v1.1 complete"]
    S2["Stage 2 Cutting and extracting — ✅ 4 components complete"]
    DEC["Foundation Decoding — The next main battleground"]
    S3["Stage 3 Measuring and adjusting"]
    S4["Stage 4 Converting — Subtitles first"]
    PLAN["Cross-cutting Planning"]
    MUX["Cross-cutting mux — ✅ Foundation complete"]
    VER["Cross-cutting Verification Three layers"]

    S1 --> S2
    S1 --> DEC
    S1 --> MUX
    S1 --> VER
    DEC --> S3
    DEC --> S4
    S3 --> VER
    MUX --> S2
    MUX --> S4
    S2 --> PLAN
    S3 --> PLAN
    S4 --> PLAN
    S0 -.->|Basis data for priorities and the task suite| S4
    S0 -.->|Basis data for priorities and the task suite| PLAN

    classDef done fill:#d4edda,stroke:#28a745,color:#155724
    classDef next fill:#fff3cd,stroke:#ffc107,color:#664d03
    class S1,S2,MUX done
    class DEC,S0 next
```

(Green = complete, yellow = next targets to start. Dotted lines represent "supplying data, not deliverables")

### Stage 0: Measuring Track Record

- **Purpose**: Collect track-record data by operation and make "priorities are decided by track record" hold. Without data, decisions cannot be made by track record, so this is placed first in the plan
- **Component to build**: Incorporating opt-in usage recording into the ffmpeg-skill side
- **Dependencies**: None. Can proceed in parallel with the other stages
- **Completion conditions**:
  - Usage records can be collected and aggregated by operation
  - The first version of the representative task suite in §6 can be defined from the collected data (the criterion for the required amount of data is not yet fixed. This document will be updated once it is fixed)
- **Axis on which it becomes better than ffmpeg**: This stage is measurement infrastructure and has no direct comparison target. However, the priorities of Stage 4 (the order of formats and operations) and the basis for the task suite used in completion judgments all depend on this stage's data

### Stage 1: Reading (probe) — Complete

- **Purpose**: Return measured values of source material. The foundation that becomes the entry and exit of all components
- **Component built**: probe v1.1 (our own header parsing of MP4/MOV, MP3, and WAV)
- **Completion conditions (achieved)**: Matches ffprobe on 51/51 items. Structured errors. Zero external crates
- **Axes better than ffmpeg (measured)**: Single binary of 557KB with no external dependencies (size), structured errors with classification (failure behavior)
- **Remaining issues**: Extending supported formats (awaiting Stage 0 track-record data). Formalizing the passport (passing measured values between components). A leading first candidate for specification publication

### Foundation: Decoding

- **Purpose**: Return compressed video and audio to pixels and waveforms. A dependency that Stage 3 and Stage 4 implicitly presuppose, made explicit as a foundation rather than hidden behind the stages
- **Components to build**:
  - Audio decoder: **Our own implementation has a relatively high priority** (there are few HW delegation targets. MP3's patents have expired, and AAC has been estimated at a scale of several thousand to 10,000 lines)
  - Video decoder: Delegate first to OS foundations (VideoToolbox / Media Foundation, etc.) and HW (NVENC, etc.). **ffmpeg / libav-based systems are not included among the backend candidates**
  - Backend contract: Include in the contract that, in environments without HW (containers / CI), it falls back to a CPU path
- **Dependencies**: Stage 1 probe (the entry and exit of the contract)
- **Completion conditions**:
  - The decoding output passes differential verification against an independent implementation (for audio, cross-checking at sample level; for video, at frame level. The criterion for allowable error is to be derived from the primary standards and fixed. Not yet fixed at this time)
  - Backends can be replaced in accordance with OMVA's contract (types, verification, structured errors)
  - The CPU path fallback in environments without HW operates as per the contract
  - Hang countermeasures (timeouts, monitoring, cancellation) are included in the contract
- **Axes on which it becomes better than ffmpeg**: Built-in contracts and verification, structured errors with classification, backend replaceability. Speed is to be confirmed by measurement on the HW delegation path

### Stage 2: Cutting and Extracting — Complete

- **Purpose**: Cutting out, extracting, joining, and repackaging into containers without re-encoding (stream copy)
- **Components built**: remux / cut / extract / join (all v1 complete. For the measured results, see the table in §2)
- **Axes better than ffmpeg (measured)**:
  - Built-in verification (remux 16/16; if verification does not match, the output is not left behind)
  - Elimination of "silently shifting" (cut's explicit statement of actual_start)
  - Elimination of "silently dropping" (remux's preservation of 2 audio tracks, explicit rejection of files containing subtitles, extract's explicit statement of tracks)
  - Structured errors with classification (invalid_argument, etc.)
- **Remaining issues**: Copy cuts have the keyframe boundary limitation. Frame-accurate cuts (partial re-encoding) are an extension after foundation decoding + Stage 4 encoding

### Stage 3: Measuring and Adjusting

- **Purpose**: Loudness measurement and normalization, and detection of black frames and silent segments. **The verification systems are assembled here and are also used for post-hoc verification in other stages**
- **Components to build**: Loudness measurement (referencing the primary standard EBU R128), loudness normalization, black frame detection, silent segment detection
- **Dependencies**: Foundation decoding (this stage does not hold without decoding. This dependency is made explicit in the design)
- **Completion conditions**:
  - Measured values pass cross-checking against expected values derived from primary standards (during the transition period, ffmpeg's equivalent functions are also used as differential detectors, but they are not treated as the reference for correct results)
  - With seeded-defect probing (source material with planted defects), measure and record the detection rate for the planted anomalies
  - This stage's measurement components are incorporated into the first layer of cross-cutting verification (self-verification) and can be called from the exit verification of other stages
- **Axes on which it becomes better than ffmpeg**: Placing the basis for measurement in the text of primary standards (independence of semantics), reusability for verification, structured measurement reports

### Stage 4: Converting

- **Purpose**: Resizing, crop, fps conversion, format conversion, subtitle processing. **Subtitles are the area of greatest external pain, and are placed at the head of this stage**
- **Components to build**: Subtitle processing (embedding, external files), resizing, crop, fps conversion, format conversion. Pixel conversion is GPU-first (with a CPU fallback contract). Encoding follows the backend policy (§5)
- **Dependencies**: Foundation decoding and encoding backends, cross-cutting mux, Stage 3's verification systems. The priority order of operations is fixed by Stage 0's track-record data
- **Completion conditions**:
  - Each component, in cross-checking against ffmpeg's equivalent function, satisfies matching as a minimum condition, and records that it exceeds ffmpeg on at least one axis, component by component
  - Subtitles: zero instances of "silently dropping" (track loss, garbled characters, and timing shifts are caught by verification, and anything that cannot be handled is explicitly rejected with a structured error)
  - "Do not touch the parts that do not change" is the default (re-encoding applies only to the declared parts. The division between the copy path and the re-encoding path is explicitly stated in the report)
- **Axes on which it becomes better than ffmpeg**: Subtitle accuracy (the concentration point of external pain), speed from the copy path being the default, built-in verification, structured errors

### Cross-cutting: Planning

- **Purpose**: Receive a declaration and convert it into a combination of components (an execution plan) and a cost estimate. The heart of §2.3
- **Component to build**: The planning component (give it substance as a component, and make it verifiable on its own)
- **Dependencies**: The component set of the execution layer (the targets of planning), the passport format (taking Stage 1's measured values as input)
- **Completion conditions**:
  - The conversion from declaration -> execution plan can be tested on its own without executing
  - Before execution, return a cost estimate of time, size, and whether re-encoding is needed. Record cross-checking between estimates and measured values (the numerical criterion for estimate accuracy is not yet fixed)
  - Reject combinations whose types do not match before execution (measure the detection rate of pre-execution rejection with seeded-defect)
- **Axes on which it becomes better than ffmpeg**: A layer that does not exist in ffmpeg. The pre-execution cost presentation and the pre-execution type checking themselves are the axes on which it exceeds ffmpeg

### Cross-cutting: Writing Out (mux)

- **Purpose**: Wrap correctly into containers such as MP4. Developed as a pair with probe's parser
- **Status**: Foundation complete in remux
- **Completion conditions**:
  - Pass specification verification (cross-checking against expected values derived from primary standards such as ISO BMFF)
  - There is a setup that can detect, through specification verification and differential verification (comparison against an independent implementation), common-cause failures in which our own probe and our own mux share the same misreading of a specification
- **Axes on which it becomes better than ffmpeg**: Built-in verification (measured cross-checking of output containers), structured errors

### Cross-cutting: Verification

- **Purpose**: At the exit of each component, cross-check expected values against measured values. A three-layer structure
  1. **Self-verification**: Cross-checking by our own probe (implemented, built into each component)
  2. **Specification verification**: Cross-checking against expected values derived from primary standards (ISO BMFF, EBU R128, etc.)
  3. **Differential verification**: Comparison against an independent implementation. During the transition period, the differential counterpart may be ffmpeg, but it is not the "reference for correct results"; it is a "detector of differences," and in the final form it is replaced by a specification-based independent test suite
- **Dependencies**: Stage 1 (the first layer), Stage 3's measurement components (reuse for post-hoc verification), a test corpus (the actual collection of odd files and broken files on the ffmpeg-skill side) and fuzzing discipline
- **Completion conditions**:
  - Measure and record, component by component, the detection rate of defects planted by seeded-defect probing
  - The count of the three types, "silently dropping," "silently shifting," and "silently stopping," is zero (when one occurs, it always surfaces through either verification or a structured error)
  - A specification-based independent test suite is in place, and differential verification against ffmpeg can be removed (a condition for the final form)
- **Axis on which it becomes better than ffmpeg**: The very existence of verification. ffmpeg has no mechanism to structurally prevent "assuming it was done"

---

## 4. Thinking on Dependencies and Implementation Order

### Why This Order

1. **Stage 0 is first in the plan**: Because both "priorities are decided by track record" and "the task suite is defined from track record" presuppose data. It can proceed in parallel with the implementation stages, and it is enough for it to be in place by the time Stage 4's priorities are fixed
2. **Stage 1 probe is the foundation of all components**: It is both ends of the common flow for all operations (entry probe -> execution -> exit probe), and was completed first. It has actually been completed
3. **Why Stage 2 could be completed before decoding**: Stream-copy operations do not require decoding. Thanks to the design in which "do not touch the parts that do not change" is the default, a practical set of operations could be assembled first without a decoding foundation
4. **Foundation decoding is the next main battleground**: Neither Stage 3 nor Stage 4 holds without decoding. Making this dependency explicit as a foundation, rather than hiding it behind the stages, is the design judgment of v0.3, and it is also placed front and center as a bottleneck in the roadmap. How to enter it (whether OS foundations first, or our own audio only first) is an undecided matter (§7), but the assessment of the realism of our own audio implementation (the MP3 patents having expired, the AAC scale estimate) is complete
5. **Why Stage 3 is placed before Stage 4**: Stage 3 is measurement, and its results are reused as cross-cutting verification components for post-hoc verification in other stages. Fattening the verification systems first supports the quality of Stage 4 (conversion = the area where verification is hardest)
6. **Cross-cutting components are grown along with the stages**: mux already has a foundation as a pair with probe, and verification thickens a layer each time a component is completed. Planning becomes more valuable the more the execution layer's components are in place, so it goes into full swing after the component set

### Common Flow for All Operations

All components follow this flow. No exceptions are made.

```mermaid
flowchart LR
    IN["Input source material"] --> P1["Entry probe — Measurement"]
    P1 --> C["Contract check — Type cross-checking"]
    C -->|Type mismatch| E1["Structured error — Stop before execution, input is unharmed"]
    C -->|Match| X["Execution — Taking measured values as input"]
    X --> P2["Exit probe — Cross-checking expected values against measured values"]
    P2 -->|Match| OK["Success — Return a report with verification results"]
    P2 -->|Mismatch| DEL["Delete the output file — Do not leave broken deliverables behind"]
    DEL --> E2["Structured error — Return with cause classification"]
```

### Transition Period: The Process of Removing the Temporary Fallback

Only during the transition period, operations for which there is no component of our own may fall back to ffmpeg. The calling interface as seen from AI is unified into one, so that it does not have to be aware of whether the back side is our own or a temporary scaffold.

```mermaid
flowchart LR
    A["Transition period — Unimplemented operations fall back to ffmpeg (temporary scaffold with an expiry date)"]
    B["Remove the fallback, starting with the operations whose components are completed"]
    C["100% in-house processing rate for operations with a track record"]
    D["Replace differential verification too with a specification-based independent test suite"]
    E["Zero dependence — Reaching the North Star"]
    A --> B --> C --> E
    B --> D --> E
```

The progress indicator for bringing things in-house is "**what percentage of operations with a track record could be processed in-house**." At the point when this ratio reaches 100%, the temporary scaffold is removed. The ffmpeg in verification is likewise limited to being a differential detector during the transition period, and is not used in the final form.

---

## 5. How to Measure Completion

### Overall (Completion of a Phase)

- Define a representative task suite (a set of editing tasks selected from Stage 0's track record), and measure the following:
  - **Success rate** (the proportion of tasks that complete with a verification pass)
  - **Verification detection rate** (the proportion of defects planted by seeded-defect probing that could be captured)
  - **Count of "silent" failures — zero is the condition** (any of silently dropping, silently shifting, or silently stopping must always surface through either verification or a structured error)
- The task suite is made concrete after Stage 0's track-record data is in place. Until then, no judgments such as "covers most" are made
- Completion of a phase (for the time being): a state in which it can be distributed as a single small binary with no external dependencies, "measure -> execute -> verify" is built into all operations, and the coverage range can be confirmed on a track-record basis

### Component by Component

- In cross-checking against ffmpeg's equivalent functions, **matching is the minimum condition** (examples: remux's file size and framemd5 matching, extract's complete packet matching)
- On top of that, record, component by component, that it **measurably exceeds ffmpeg on at least one of the axes of accuracy, presence or absence of verification, failure behavior, speed, and size, and does not silently fall behind on the other axes**
- Track-record examples: cut's explicit statement of actual_start (transparency of accuracy), remux's built-in verification, structured errors in all components (failure behavior), probe's 557KB (size)
- The final basis for "correctness" is placed not in matching ffprobe, but in the text of the primary standards. Confirmation of matching is a means for the transition period, not the definition of the specification

---

## 6. Risks and Undecided Matters

### Undecided Matters (from Design §10)

| Item | Status | How it will be decided |
|---|---|---|
| Official name (OMVA is a provisional name) | Undecided | To be decided separately. It also affects the timing of integration into a single binary |
| Format priority order | Undecided | Awaiting Stage 0 track-record data |
| Timing of integrating the components into a single binary + subcommands | Undecided | After the name is fixed |
| Start timing for specification publication | Undecided | Starting with the stage whose component contracts have solidified through track record. The leading first target is probe's contract |
| Selection of the first backend for the decoding foundation | Undecided | Whether to enter from OS foundations, or to enter from our own audio only. It is the next main battleground and will be decided early |

### Risks (the unresolved items among the points in the Fable review)

1. **Common-cause failure**: If our own probe and our own mux share the same misreading of a specification, self-verification (the first layer) alone lets it pass through. Specification verification (the second layer) and differential verification (the third layer) are the countermeasures, but a specification-based independent test suite is not yet in place. Until it is in place, we depend on transition-period differential verification (ffmpeg)
2. **Boundary shift in chunk parallelism**: Time-chunk parallelism is a source of "silently shifting." The discipline of making boundary cross-check verification mandatory, and not parallelizing operations that cannot be verified, is yet to be implemented
3. **Patents and licenses**: The policy is to explicitly state, component by component, "on which rights it rests" for codec patents and specification document rights, but detailed examination for when we step into our own implementations of AAC and the like has not yet started
4. **Environments without a GPU**: The main battleground for AI agents may be containers / CI. The CPU fallback contract has been fixed as policy, but implementation and measurement come after foundation decoding
5. **Corruption of delivery specification data**: The policy is to place only the "interface for supplying" specification data in the contract, without baking it into the engine. Interface design has not yet started
6. **Requirements for standardization**: A conformance test suite, specification versioning and change management, explicit citation of references to primary standards, and the license and governance of specification documents. All of these need to be in place before specification publication begins
7. **Task suite undefined**: The overall completion judgment depends on Stage 0's data. If Stage 0 is delayed, "how to measure completion" itself is left hanging, so Stage 0 is started early, in parallel with the implementation stages
8. **Distribution of test fixtures**: The actual corpus (about 7.3MB) is outside the repository (on Google Drive) due to constraints of the GitHub connector. From the standpoint of reproducibility by third parties, the distribution method needs to be put in place

---

*This document is subordinate to docs/design.md (overall design v0.3). If the design and this document conflict, the design prevails and this document is to be updated.*
