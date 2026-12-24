#!/usr/bin/env python3
"""OMVA against ffmpeg: the same jobs for both, and who is ahead.

- Right answers: questions whose answer is known from how the material is made
  (questions.py). Neither of the two programs is the judge.
- Time and memory: one or two long jobs for each component (speed.py).

The exit code is 1 if OMVA is behind in something that is not listed below with
a reason, or further behind than the list allows. The rules are in
docs/comparison-with-ffmpeg.md.

Run: python3 tests/versus/run_tests.py [<components>]   (needs target/release and ffmpeg, on Linux)
"""
import os
import subprocess
import sys
import tempfile

import media
from questions import COMPONENTS, Score
from speed import JOBS, Stopwatch

# Less than this is no difference. Times vary, above all on the shared computers of
# the CI, so that being slower without a reason in the list fails only from 1.5 on.
TIME_MARGIN, LEAST_SECONDS, MEMORY_MARGIN = 1.2, 0.02, 1.1
UNLISTED = {"time": 1.5, "memory": 1.1}

# Questions that OMVA does not answer rightly, and why.
OTHER_TRACKS = "cut, extract, join and remux refuse a movie that has other tracks than pictures and sound"
UNANSWERED = {
    ("remux", "subtitles"): OTHER_TRACKS,
    ("remux", "chapters"): OTHER_TRACKS,
    ("remux", "the timecode of a camera"): OTHER_TRACKS,
    ("remux", "uncompressed sound in MOV"): "remux takes only what MP4 can hold, even if the output is a MOV file (stage2-spec.md §4.1)",
    ("cut", "beginning of a part, between key frames, to one picture"):
        "cut begins at the key frame in front and states it as actual_start (cut-extract-join-spec.md §11-4)",
    ("loudness", "six channels"): "more than two channels are refused (loudness-spec.md §3.1)",
    ("frame", "size of a picture from a phone that was held upright"): "frame writes a picture as it is stored and does not say that it has to be turned",
}
# Jobs in which it needs more time or memory: how many times that of ffmpeg is
# accepted, and why it is more. The newer the processor, the faster is ffmpeg in
# comparison, so the limits come from the computers of the CI.
SLOW_PICTURES = "the H.264 decoder has no vector instructions of its own, and checks its arithmetic for overflows"
WHOLE_SOUND = "the whole sound is held in memory"
SLOWER = {
    ("cut", "8 min out of 10 min of uncompressed sound"): (8, "every sample is copied and checked on its own, 48000 a second"),
    ("decode", "5 min of AAC"): (6, "60 percent of the work goes into a transform for which there are faster ways; the output is read back and compared"),
    ("decode", "5 min of MP3"): (3.2, "the decoder has no vector instructions of its own; the output is read back and compared"),
    ("loudness", "measure 10 min of WAV"): (3, "the peaks between the samples are calculated even where they cannot be the highest"),
    ("silence", "10 min of WAV"): (2.5, "two scans that share no code go through the sound sample by sample"),
    ("black", "1 min of 1080p"): (4, SLOW_PICTURES),
    ("frame", "a picture in 1 min of 1080p"): (2, SLOW_PICTURES),
}
LARGER = {
    ("loudness", "measure 10 min of WAV"): (22, WHOLE_SOUND),
    ("loudness", "make 1 min of WAV louder"): (3, WHOLE_SOUND),
    ("silence", "10 min of WAV"): (13, WHOLE_SOUND),
    ("analyze", "1 min of 1080p"): (2, WHOLE_SOUND),
    ("black", "1 min of 1080p"): (1.4, "pictures are decoded ahead on several threads"),
}


def main():
    chosen = sys.argv[1:] or list(COMPONENTS)
    unknown = [name for name in chosen if name not in COMPONENTS]
    if unknown:
        sys.exit(f"no component: {' '.join(unknown)}")
    stopwatch, scores, jobs = Stopwatch(), [], []
    with tempfile.TemporaryDirectory() as directory:
        def folder(name, make=None):
            path = os.path.join(directory, name)
            if make and not os.path.exists(path):
                make(path)
            return path

        media.movie(folder("plain.mp4"), 300)
        for name in chosen:
            print(name, flush=True)
            scores.append(Score(name, folder))
            COMPONENTS[name](scores[-1], folder)
            for what, *job in JOBS[name]:
                jobs.append((name, what, *stopwatch.job(name, folder, *job)))
                print("  {1}: {2[0]:.2f} s, {2[1]:.0f} MB; ffmpeg {3[0]:.2f} s, {3[1]:.0f} MB".format(*jobs[-1]), flush=True)
    lines, failures = report(scores, jobs, stopwatch.least)
    print("\n" + "\n".join(lines))
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
    print("".join(f"\nFAIL {failure}" for failure in failures) or "\nOK: behind only where the list says so")
    return 1 if failures else 0


def report(scores, jobs, least):
    """The tables in Markdown, and what the lists do not allow."""
    version = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.split()[2]
    reasons, failures = [], []
    for score in scores:
        for question, ours, _ in score.answers:
            reason = UNANSWERED.get((score.component, question))
            if not ours and reason:
                reasons.append(f"- {score.component}: {question}: {reason}")
            elif not ours:
                failures.append(f"{score.component}: {question}: a wrong answer")
            elif reason:
                failures.append(f"{score.component}: {question}: answered rightly now, so take it out of UNANSWERED")

    axes = [("time", 0, SLOWER, TIME_MARGIN, LEAST_SECONDS, "{:.2f}", 0.01, "s"), ("memory", 1, LARGER, MEMORY_MARGIN, 0, "{:.0f}", least, "MB")]
    rows, counts = [], {"time": [0, 0, 0], "memory": [0, 0, 0]}
    for component, what, *sides in jobs:
        cells = [f"{component}: {what}"]
        for axis, i, accepted, margin, smallest, form, floor, unit in axes:
            ours, theirs = (max(side[i], floor) for side in sides)
            winner = 0 if abs(ours - theirs) < smallest or max(ours, theirs) < margin * min(ours, theirs) else 1 if ours < theirs else 2
            counts[axis][winner] += 1
            texts = ["≤ " * (side[i] <= 1.02 * floor) + form.format(max(side[i], floor)) for side in sides]
            if winner:
                texts[winner - 1] = f"**{texts[winner - 1]}**"
            cells.append(f"{texts[0]} / {texts[1]} {unit}")
            if winner == 2:
                limit, reason = accepted.get((component, what), (UNLISTED[axis], "no reason is listed"))
                if ours > limit * theirs:
                    failures.append(f"{cells[0]}: {ours / theirs:.1f} times the {axis} of ffmpeg, accepted are {limit}")
                reasons.append(f"- {cells[0]}, {ours / theirs:.1f} times the {axis}: {reason}")
        rows.append(f"| {' | '.join(cells)} |")

    rights = [sum(answer[side] for score in scores for answer in score.answers) for side in (1, 2)]
    asked = sum(len(score.answers) for score in scores)
    with open("/proc/cpuinfo", encoding="utf-8") as f:
        model = next((line.split(":")[1].strip() for line in f if line.startswith("model name")), "of an unknown model")
    lines = [f"### OMVA against ffmpeg {version}, {os.cpu_count()} processors {model}", "",
             f"- Right answers to {asked} questions: OMVA {rights[0]}, ffmpeg {rights[1]}",
             *(f"- {axis.capitalize()} of {len(jobs)} jobs: OMVA ahead in {ahead}, level in {level}, behind in {behind}"
               for axis, (level, ahead, behind) in counts.items()),
             "", "| Right answers | OMVA | ffmpeg |", "|---|---|---|",
             *(f"| {score.component} | {sum(a[1] for a in score.answers)} of {len(score.answers)} | {sum(a[2] for a in score.answers)} of {len(score.answers)} |"
               for score in scores),
             "", "| OMVA / ffmpeg | Time | Memory |", "|---|---|---|", *rows]
    return lines + (["", "Where OMVA is behind:", "", *reasons] if reasons else []), failures


if __name__ == "__main__":
    sys.exit(main())
