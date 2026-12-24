#!/usr/bin/env python3
"""OMVA against ffmpeg: the same jobs for both, and who is ahead.

- Right answers: questions whose answer is known from how the material is made
  (questions.py). Neither of the two programs is the judge.
- Time and memory: one or two long jobs for each component (speed.py).
- What matters to a caller that cannot look at the result, such as an AI: wrong
  answers that are reported as success, results in JSON, the number of commands.
- Extent: how much of what ffmpeg lists OMVA can do at all.

The exit code is 1 if OMVA is behind in something that is not listed below with
a reason, or further behind than the list allows. The rules are in
docs/comparison-with-ffmpeg.md.

The log is in English. The summary that CI shows is in Japanese (japanese.py),
because the owner reads it.

Run: python3 tests/versus/run_tests.py [<components>]   (needs target/release and ffmpeg, on Linux)
"""
import os
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass

import media
from japanese import JAPANESE
from questions import COMPONENTS, Score
from speed import JOBS, Stopwatch

# Less than this is no difference. Times vary, above all on the shared computers of
# the CI, so that being slower without a reason in the list fails only from 1.5 on.
TIME_MARGIN, LEAST_SECONDS, MEMORY_MARGIN = 1.2, 0.02, 1.1
UNLISTED = {"time": 1.5, "memory": 1.1}

# The files are in memory if it has 4 GB for them, so that the speed of a disk does
# not count: OMVA waits until its output is on the disk, and ffmpeg does not.
MEMORY = "/dev/shm"
FOLDER = MEMORY if os.path.isdir(MEMORY) and shutil.disk_usage(MEMORY).free > 4e9 else None

# What of the things that ffmpeg lists OMVA can do too, within the limits that its
# specifications state. The names are those of ffmpeg.
COUNTERPARTS = {
    "demuxers": ("formats to read", ["mov,mp4,m4a,3gp,3g2,mj2", "mp3", "wav"]),
    "muxers": ("formats to write", ["ipod", "mov", "mp4", "wav"]),
    "decoders": ("decoders", ["aac", "h264", "mp3", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_u8"]),
    "encoders": ("encoders", ["pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_u8", "png"]),
    "filters": ("filters", ["blackdetect", "ebur128", "loudnorm", "silencedetect"]),
}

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
SLOW_PICTURES = "the H.264 decoder reads and transforms the coefficients one by one, and checks its arithmetic for overflows"
WHOLE_SOUND = "the whole sound is held in memory"
SLOWER = {
    ("cut", "8 min out of 10 min of uncompressed sound"): (8, "every sample is copied and checked on its own, 48000 a second"),
    ("decode", "5 min of AAC"): (6, "60 percent of the work goes into a transform for which there are faster ways; the output is read back and compared"),
    ("decode", "5 min of MP3"): (3.2, "the decoder has no vector instructions of its own; the output is read back and compared"),
    ("loudness", "measure 10 min of WAV"): (3, "the peaks between the samples are calculated even where they cannot be the highest"),
    ("silence", "10 min of WAV"): (2.5, "two scans that share no code go through the sound sample by sample"),
    ("black", "1 min of 1080p"): (3.5, SLOW_PICTURES),
    ("frame", "a picture in 1 min of 1080p"): (2.2, SLOW_PICTURES),
}
LARGER = {
    ("loudness", "measure 10 min of WAV"): (30, WHOLE_SOUND),
    ("loudness", "make 1 min of WAV louder"): (3.5, WHOLE_SOUND),
    ("silence", "10 min of WAV"): (19, WHOLE_SOUND),
    ("analyze", "1 min of 1080p"): (2.6, WHOLE_SOUND),
    ("black", "1 min of 1080p"): (1.6, "pictures are decoded ahead on several threads"),
}


def main():
    chosen = sys.argv[1:] or list(COMPONENTS)
    unknown = [name for name in chosen if name not in COMPONENTS]
    if unknown:
        sys.exit(f"no component: {' '.join(unknown)}")
    scores, jobs = [], []
    with tempfile.TemporaryDirectory(dir=FOLDER) as directory:
        def folder(name, make=None):
            path = os.path.join(directory, name)
            if make and not os.path.exists(path):
                make(path)
            return path

        stopwatch = Stopwatch(folder)
        media.movie(folder("plain.mp4"), 300)
        for name in chosen:
            print(name, flush=True)
            scores.append(Score(name, folder))
            COMPONENTS[name](scores[-1], folder)
            for what, *job in JOBS[name]:
                jobs.append((name, what, stopwatch.job(name, folder, *job)))
                sides = ["{time:.2f} s, {memory:.0f} MB".format(**side) for side in jobs[-1][2]]
                print(f"  {what}: {sides[0]}; ffmpeg {sides[1]}", flush=True)
    axes = [Axis("time", "s", "{:.2f}", 0.01, LEAST_SECONDS, TIME_MARGIN, SLOWER, "faster", "slower"),
            Axis("memory", "MB", "{:.0f}", stopwatch.least, 0, MEMORY_MARGIN, LARGER, "less", "more")]
    reasons, failures = judge(scores, jobs, axes)
    print("\n" + "\n".join(tables(scores, jobs, axes, lambda text: text)))
    print("\nWhere OMVA is behind:\n\n" + "\n".join(reasons or ["- nowhere"]))
    print("".join(f"\nFAIL {failure}" for failure in failures) or "\nOK: behind only where the list says so")
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("\n".join([*tables(scores, jobs, axes, JAPANESE.__getitem__), "", JAPANESE["reasons"], "",
                               *(f"- FAIL {failure}" for failure in failures)]) + "\n")
    return 1 if failures else 0


@dataclass
class Axis:
    name: str
    unit: str
    form: str
    # Less cannot be measured.
    floor: float
    # A difference or a factor below these is none.
    smallest: float
    margin: float
    # The jobs in which OMVA may be behind, and how far.
    limits: dict
    better: str
    worse: str

    def compare(self, sides):
        """Who is ahead (0: nobody, 1: OMVA, 2: ffmpeg), and by which factor."""
        ours, theirs = (max(side[self.name], self.floor) for side in sides)
        factor = max(ours, theirs) / min(ours, theirs)
        return 0 if abs(ours - theirs) < self.smallest or factor < self.margin else 1 if ours < theirs else 2, factor

    def is_lowest(self, side):
        return side[self.name] <= 1.05 * self.floor

    def verdict(self, sides, t):
        winner, factor = self.compare(sides)
        number = f"{factor:.0f}" if factor > 9.95 else f"{factor:.1f}"
        if winner == 0:
            return t("level")
        if winner == 2:
            return t("{} times " + self.worse).format(number)
        return f"**{t(('at least ' if self.is_lowest(sides[0]) else '') + '{} times ' + self.better).format(number)}**"

    def values(self, sides):
        return " / ".join("≤ " * self.is_lowest(side) + self.form.format(max(side[self.name], self.floor)) for side in sides) + " " + self.unit


def judge(scores, jobs, axes):
    """Where OMVA is behind and why, and what of it the lists do not allow."""
    reasons, failures = [], []
    for score in scores:
        for question, ours, _ in score.answers:
            reason = UNANSWERED.get((score.component, question))
            if ours != "right" and reason:
                reasons.append(f"- {score.component}: {question}: {reason}")
            elif ours != "right":
                failures.append(f"{score.component}: {question}: {'refused' if ours == 'refused' else 'a wrong answer'}")
            elif reason:
                failures.append(f"{score.component}: {question}: answered rightly now, so take it out of UNANSWERED")
    for component, what, sides in jobs:
        for axis in axes:
            winner, factor = axis.compare(sides)
            if winner == 2:
                limit, reason = axis.limits.get((component, what), (UNLISTED[axis.name], "no reason is listed"))
                reasons.append(f"- {component}: {what}, {factor:.1f} times the {axis.name}: {reason}")
                if factor > limit:
                    failures.append(f"{component}: {what}: {factor:.1f} times the {axis.name} of ffmpeg, accepted are {limit}")
    return reasons, failures


def extent(kind):
    """A kind of things that ffmpeg lists, how many it lists, and how many of them
    OMVA can do too."""
    text = subprocess.run(["ffmpeg", "-hide_banner", "-" + kind], capture_output=True, text=True).stdout
    # Flags of a fixed width, which can be spaces, are in front of each name. The
    # lines that explain them have " = " in them.
    name = {"decoders": 8, "encoders": 8, "filters": 4}.get(kind, 5)
    listed = {line[name:].split()[0] for line in text.splitlines() if line[name - 1:name] == " " and " = " not in line}
    what, names = COUNTERPARTS[kind]
    if not listed.issuperset(names):
        raise ValueError(f"ffmpeg has no {kind} {set(names) - listed}")
    return what, len(listed), len(names)


def tables(scores, jobs, axes, t):
    """The result in Markdown. `t` translates a phrase."""
    version = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.split()[2]
    with open("/proc/cpuinfo", encoding="utf-8") as f:
        model = next((line.split(":")[1].strip() for line in f if line.startswith("model name")), "?")
    asked = [answers[1:] for score in scores for answers in score.answers]

    def count(answers, verdict):
        return " | ".join(str([answer[side] for answer in answers].count(verdict)) for side in (0, 1))

    lines = [f"### {t('OMVA against ffmpeg {}').format(version)}", "", f"{os.cpu_count()} × {model}", "",
             "| | OMVA | ffmpeg |", "|---|---|---|",
             f"| {t('Right answers to {} questions').format(len(asked))} | {count(asked, 'right')} |",
             f"| {t('Wrong answers reported as success')} | {count(asked, 'wrong')} |",
             f"| {t('Results in JSON, of {} jobs').format(len(jobs))} | {' | '.join(str(sum(sides[i]['json'] for *_, sides in jobs)) for i in (0, 1))} |",
             f"| {t('Commands for {} jobs').format(len(jobs))} | {' | '.join(str(sum(sides[i]['commands'] for *_, sides in jobs)) for i in (0, 1))} |",
             "", f"| {t('{} jobs').format(len(jobs))} | {t('OMVA ahead')} | {t('level')} | {t('OMVA behind')} |", "|---|---|---|---|"]
    for axis in axes:
        winners = [axis.compare(sides)[0] for *_, sides in jobs]
        lines.append(f"| {t(axis.name)} | {winners.count(1)} | {winners.count(0)} | {winners.count(2)} |")
    lines += ["", f"| {t('job')} | {' | '.join(t(axis.name) for axis in axes)} | {' | '.join(t(axis.name) + ', OMVA / ffmpeg' for axis in axes)} |",
              "|---|---|---|---|---|"]
    lines += [f"| {component}: {t(what)} | {' | '.join(axis.verdict(sides, t) for axis in axes)} | {' | '.join(axis.values(sides) for axis in axes)} |"
              for component, what, sides in jobs]
    lines += ["", f"| {t('right answers')} | OMVA | ffmpeg | {t('questions')} |", "|---|---|---|---|"]
    lines += [f"| {score.component} | {count([answers[1:] for answers in score.answers], 'right')} | {len(score.answers)} |" for score in scores]
    lines += ["", f"| {t('what ffmpeg lists')} | ffmpeg | {t('OMVA can do it too')} |", "|---|---|---|"]
    return lines + [f"| {t(what)} | {listed} | {ours} |" for what, listed, ours in map(extent, COUNTERPARTS)]


if __name__ == "__main__":
    sys.exit(main())
