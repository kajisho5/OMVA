# pcm-files: read and write AIFF, AIFC, CAF, RF64, BW64 and AU PCM

## Implementation

Add checked chunk readers and writers for interleaved PCM, with borrowed payloads, validated sample counts, integer AIFF extended rates and 64-bit sizes. Repack raw signed/unsigned integers from 1 to 64 significant bits, left-aligned in whole bytes, and either byte order. Validate zero padding and WAVE_FORMAT_EXTENSIBLE subformats, and resolve ds64 entries for additional chunks with distinct IDs. Preserve binary32 and binary64 sample bits.

## Verification

Five isolated unit tests passed, including truncation at every byte and independent 44100 Hz and bias vectors. The generated script wrote 70 container/sample combinations and recovered the PCM with our reader. ffmpeg n9.1 decoded 68 to matching raw bytes. For the two 64-bit integer cases, the raw s64le muxer was unavailable, so we checked identical demuxed packet data with -c:a copy -f data. The new cases cover six-channel AIFF, AIFC, RF64 and BW64 at 1/4/8/12/16/20/24/28/32 bits and 64-bit RF64/BW64. Exploratory ffmpeg checks of 40/48/56-bit integers did not yield usable packets. Disabling padding validation, changing a subformat GUID byte and looking up the wrong ds64 ID each broke its targeted test. Changing the bias mask or extended exponent failed known_values. A wrong ds64 file length failed chunks.

Linux only. Local builds use debug symbols off for dev/test, incremental off, release LTO off and 16 release codegen units. Overflow checks remain enabled.

## Scope and remaining checks

Wave64 explicitly returns unsupported. The linked whitepaper was inaccessible (403) and the public GUID list did not establish inclusive sizes or alignment. No guessing. PCM subset only. No compressed AIFC, fractional rates, ADM metadata processing or repeated ds64 table IDs. RF64 emits extensible headers for multichannel, non-byte-aligned or >16-bit integer formats. BW64 uses the basic format header. IEEE float in BW64 is an interoperability extension outside the BS.2088-2 PCM profile. No files above 4 GiB tested. Per-container restrictions apply, including unsigned 8-bit WAVE and signed integer AIFF. No nonlinear companding. macOS and Windows byte identity has not been tested. No program integration.

## Sources

- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/AIFF.html
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/Docs/AIFF-C.9.26.91.pdf
- https://developer.apple.com/library/archive/documentation/MusicAudio/Reference/CAFSpec/CAF_spec/CAF_spec.html
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AU/AU.html
- https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/WAVE.html
- https://tech.ebu.ch/files/live/sites/tech/files/shared/tech/tech3306v1_1.pdf
- https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.2088-2-202511-I!!PDF-E.pdf
- https://wiki.multimedia.cx/index.php/Sony_Wave64
- https://www.vcs.de/fileadmin/user_upload/MBS/PDF/Whitepaper/Informations_about_Sony_Wave64.pdf

## Repository checks

On Linux, cargo test passed (704 tests), cargo clippy and example Clippy completed without warnings, and cargo test for the example succeeded. python3 .claude/skills/verify/check.py pcm-files passed (1/1) with the pinned ffmpeg toolchain.
