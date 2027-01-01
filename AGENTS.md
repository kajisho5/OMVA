# Rules for Everybody Who Works on OMVA

OMVA is to replace ffmpeg completely: one program for each job, written in Rust, which an AI can use without guesswork. `README.md` lists the programs, `docs/` has a specification for each of them.

**The gravest defect is a wrong result that is reported as a success.** A program returns a result that it has verified, or an error with a reason. It never guesses, and never leaves something out without saying so.

## Who Works on What

Several agents work on this repository at the same time. So that they don't get into each other's way:

- One task, one branch, one pull request. The tasks are in `docs/tasks/`. Do what the task says and nothing more; write what else you noticed into the pull request
- Change only the files that the task names. Everything that several programs share (`src/mux/`, `src/movie.rs`, `src/matroska.rs`, `src/sound.rs`, `src/output.rs`, `docs/error-taxonomy.md`) is changed by its maintainer, who also connects a new codec to the programs
- Never push to `main`, never merge, never rewrite the history of a branch that is pushed, and leave the branches of others alone
- If the task cannot be done as it is written, stop and say why in the pull request. Don't change the task or its tests so that they fit

## Code

- Rust, edition 2021, the latest stable compiler, and only the standard library: no crates, no `unsafe`, no C
- All codecs are our own work. **Write them from the text of the standard. Don't open or copy the source code of ffmpeg or of any other implementation of the codec, and don't reproduce it from memory.** Papers, patents and documents that describe a method are fine; name them in the pull request
- Input is hostile. No panic, no endless loop, no memory in proportion to a number that a file merely claims. Arithmetic that can overflow is an error in release builds too (`overflow-checks = true`), so use checked or wider types where a file decides about the numbers
- Errors are `PErr` values (`src/lib.rs`) with a code from `docs/error-taxonomy.md`: `corrupt("invalid_bitstream", …)` for damaged data, `unsupported("…", …)` for what is not implemented. The message says what was found, and where
- The same input gives the same bytes on Linux, macOS and Windows. Mathematical functions come from `src/math.rs`, not from the standard library
- Don't hide an error, weaken a check or skip a test to get a green run. Find the cause
- Comments say why, in plain English, and only what the code does not show. Don't run `cargo fmt`; write like the code around it
- Correct and complete comes first. Speed is measured and improved later, in a pull request of its own

## Tests

```sh
cargo test
cargo clippy
python3 .claude/skills/verify/check.py <component>
```

- `check.py` builds the programs, downloads the version of ffmpeg that CI uses from github.com, and runs `tests/<component>/run_tests.py`. Without this download, say in the pull request that this part was not run
- Expected values come from the standard, from signals that are known in advance, or from programs that do not derive from ours. That ffmpeg says the same is evidence, not proof, because ffmpeg has defects too
- A correction of a defect comes with a test that fails without it
- Plant a few mistakes in your own code and see whether the tests find them. Say which ones in the pull request
- Test files are made by the tests themselves. Don't commit media, and never use real names, places or events

## Text and Commits

- Code, comments, commits, pull requests and the documents in `docs/` are in English. `docs/ja/` has Japanese copies with the same structure; whoever changes one of a pair changes both
- The subject of a commit is `component: what changes`
- No secrets, and no personal data, in files, commits or pull requests
- The pull request says what was done, which commands ran and what they showed, and **what was not verified**. "It should work" is not a result
