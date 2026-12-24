---
name: verify
description: Check a change to OMVA by running the built components on real media, trying to break them, and timing them against ffmpeg. Use before opening or merging a pull request that changes src/, but not for documentation alone.
---

# Verify a change to OMVA

The worst failure here is wrong output that reports success. A green `cargo test` does not rule it out.

1. **Run the components on real files.** Name the ones the change touches, or none for all of them:

   ```sh
   python3 .claude/skills/verify/check.py black cut
   ```

   It builds the release binaries, gets the ffmpeg version that CI uses, writes the media that is not in the repository, and runs `tests/<component>/run_tests.py`. The first run takes about two minutes, a later one of everything about one. With the ffmpeg of the system (6.1) `probe`, `frame` and `h264` fail for reasons that are not ours, so don't run the scripts without it.

   Code that several components share (readers, `src/mux`, `src/sound.rs`, the H.264 backend) touches all of them.

2. **Try to break the change** on files the tests don't have: cut off in the middle, empty, a name with Japanese and spaces, two audio tracks, subtitles, a time past the end, an output that already exists or is the input itself. Each run has to end in one of two ways: a verified output, or exit code 1 with one JSON error on stderr and no output file.

3. **Time it against ffmpeg.** Speed is a goal of the project, not a bonus. Use at least a minute of 1080p and the best of three runs, for example:

   ```sh
   ffmpeg=~/.cache/omva-verify/media/bin/ffmpeg
   $ffmpeg -v error -f lavfi -i testsrc2=size=1920x1080:rate=30:duration=60 -c:v libx264 -preset veryfast -pix_fmt yuv420p -g 30 /tmp/long.mp4
   time target/release/black /tmp/long.mp4 > /dev/null
   time $ffmpeg -v error -i /tmp/long.mp4 -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -
   ```

   A change that makes a component slower needs a reason in the pull request.

4. **Have the diff reviewed before it goes to main**: `/code-review medium`, once. Fix what it marks Important. No other reviewer reads the pull requests: the review bot skips this repository.

5. **Say what you ran and what it showed**, with both times and the number of cores. If something did not build or run, give the error. "It matched" is not enough to call a component done (docs/handover.md §6).

CI repeats the build on macOS and Windows, compares the bytes there, and runs `tests/apple` on macOS. Leave that part to it.
