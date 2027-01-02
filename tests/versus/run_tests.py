#!/usr/bin/env python3
"""OMVA against ffmpeg: the same jobs for both, and who is ahead.

- Right answers: questions whose answer is known from how the material is made
  (questions.py). Neither of the two programs is the judge.
- Time and memory: one or two long jobs for each component (speed.py).
- Size: how large movies are at the same quality (sizes.py).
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
import sizes
from japanese import JAPANESE
from questions import COMPONENTS, MORE, PROGRAMS, Score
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
    "demuxers": ("formats to read", ["aac", "ac3", "aiff", "apng", "au", "avi", "bmp_pipe", "caf", "dpx_pipe", "eac3", "exr_pipe", "flac", "flv", "gif",
                                     "gif_pipe", "h261", "h264", "hdr_pipe", "hevc", "ico", "ivf", "j2k_pipe", "jpeg_pipe", "jpegls_pipe", "matroska,webm",
                                     "mov,mp4,m4a,3gp,3g2,mj2", "mp3", "mpeg", "mpegts", "mpegvideo", "mxf", "obu", "ogg", "pam_pipe", "pbm_pipe", "pcx_pipe",
                                     "pfm_pipe", "pgm_pipe", "png_pipe", "ppm_pipe", "psd_pipe", "qoi_pipe", "sgi_pipe", "srt", "tiff_pipe", "wav",
                                     "webp_anim", "webp_pipe", "webvtt", "xbm_pipe", "xpm_pipe", "yuv4mpegpipe"]),
    "muxers": ("formats to write", ["ac3", "adts", "aiff", "apng", "au", "avi", "caf", "eac3", "flac", "flv", "gif", "h264", "hevc", "ico", "ipod", "ivf",
                                    "matroska", "mov", "mp3", "mp4", "mpeg", "mpeg1video", "mpeg2video", "mpegts", "mxf", "obu", "oga", "opus", "wav", "webm",
                                    "webp"]),
    "decoders": ("decoders", ["aac", "ac3", "adpcm_ima_oki", "adpcm_ima_qt", "adpcm_ima_wav", "adpcm_ms", "adpcm_yamaha", "apng", "av1", "bmp", "dpx", "eac3",
                              "exr", "ffv1", "flac", "gif", "h261", "h264", "hap", "hdr", "hevc", "jpeg2000", "jpegls", "mjpeg", "mp1", "mp2", "mp3",
                              "mpeg2video", "pam", "pbm", "pcm_alaw", "pcm_f32be", "pcm_f32le", "pcm_f64be", "pcm_f64le", "pcm_mulaw", "pcm_s16be",
                              "pcm_s16le", "pcm_s24be", "pcm_s24le", "pcm_s32be", "pcm_s32le", "pcm_s8", "pcm_u8", "pcx", "pfm", "pgm", "png", "ppm", "psd",
                              "qoi", "r10k", "r210", "rawvideo", "sgi", "subrip", "targa", "theora", "tiff", "v210", "vp8", "vp9", "webp", "webp_anim",
                              "webvtt", "xbm", "xpm"]),
    "encoders": ("encoders", ["aac", "ac3", "adpcm_ima_qt", "adpcm_ima_wav", "adpcm_ms", "adpcm_yamaha", "apng", "bmp", "dpx", "exr", "ffv1", "flac", "gif",
                              "hap", "jpeg2000", "jpegls", "libvpx", "libwebp", "libwebp_anim", "libx264", "mjpeg", "mov_text", "mp2", "pam", "pbm",
                              "pcm_alaw", "pcm_f32be", "pcm_f32le", "pcm_f64be", "pcm_f64le", "pcm_mulaw", "pcm_s16be", "pcm_s16le", "pcm_s24be",
                              "pcm_s24le", "pcm_s32be", "pcm_s32le", "pcm_u8", "pcx", "pgm", "png", "ppm", "qoi", "r10k", "r210", "rawvideo", "sgi",
                              "targa", "tiff", "v210", "xbm"]),
    "filters": ("filters", ["acompressor", "afade", "agate", "alimiter", "amix", "aphasemeter", "aphaser", "asoftclip", "avgblur", "bass", "bilateral",
                            "biquad", "blackdetect", "boxblur", "chorus", "chromakey", "colorchannelmixer", "colorkey", "colorlevels", "colortemperature",
                            "convolution", "crop", "crossfeed", "curves", "deblock", "deesser", "delogo", "despill", "dilation", "drawgrid", "ebur128",
                            "eq", "equalizer", "erosion", "exposure", "extrastereo", "fade", "flanger", "fps", "freezedetect", "gblur", "hflip", "highpass",
                            "highshelf", "hsvhold", "hue", "lenscorrection", "loudnorm", "lowpass", "lowshelf", "lut1d", "lut3d", "median", "nlmeans",
                            "noise", "overlay", "pad", "perspective", "pixelize", "rotate", "scale", "scroll", "shear", "silencedetect", "sobel",
                            "subtitles", "transpose", "treble", "tremolo", "unsharp", "vflip", "vfrdet", "vibrance", "vibrato", "vignette", "volume"]),
}

# Questions that OMVA does not answer rightly, and why.
UNANSWERED = {
    ("loudness", "six channels"): "more than two channels are refused (loudness-spec.md §3.1)",
}
# Jobs in which it needs more time or memory: how many times that of ffmpeg is
# accepted, and why it is more. The newer the processor, the faster is ffmpeg in
# comparison, so the limits come from the computers of the CI.
SLOW_PICTURES = "ffmpeg's H.264 decoder uses instructions that were written by hand for each kind of processor"
SLOW_HEVC = "ffmpeg's HEVC decoder uses instructions that were written by hand for each kind of processor, and divides a picture among threads"
SLOW_AV1 = "the decoders for AV1, VP9, VP8 and MPEG-2 leave it to the compiler to use the vector instructions of the processor. Those of ffmpeg were written by hand for each kind of processor"
SLOW_PHOTOS = "the pictures are decoded and written on one thread and without vector instructions written by hand, and what was written is read back and compared"
SLOW_FILTERS = "each pixel goes through real numbers one after the other, and OMVA encodes at a finer quality by default"
SLOW_ENCODING = "x264 has vector instructions written by hand, and OMVA encodes at a finer quality by default"
SLOW_CODECS = "the codecs for it are written for a right result first. Each picture is also decoded again, out of the finished file as well, and compared"
SLOWER = {
    ("remux", "1 min of 1080p to MKV"): (2.4, "the movie is verified in memory before it is written, and the file again afterwards. The ratio depends on the processor: 1.3 and 2.0 were measured"),
    ("remux", "1 min of 1080p to a transport stream"): (2.8, "the finished file is read back and compared with the movie, packet by packet. The ratio depends on the processor: 1.8 was measured"),
    ("remux", "the pictures of 1 min of 1080p without a container"): (9, "the finished stream is read, divided into pictures again and compared with the movie. ffmpeg only copies. The ratio depends on the processor: 5.0 was measured"),
    ("decode", "5 min of ADPCM"): (2.6, "the blocks are decoded one after the other, and the output is read back and compared. The ratio depends on the processor: 1.4 was measured"),
    ("decode", "5 min of FLAC"): (2.2, "the MD5 checksum of the samples is compared, and the output is read back and compared. Each of them is the work of one thread, whose share depends on the processor"),
    ("decode", "10 min of WAV as FLAC"): (9, "each frame is coded with several predictors for left, right, middle and side, of which the shortest are kept, and the finished file is decoded again and compared"),
    ("decode", "5 min of AC-3 in 5.1"): (1.8, "the output is read back and compared, and the decoder has no vector instructions written by hand. The ratio depends on the processor: 1.1 and 1.4 were measured"),
    ("black", "1 min of 1080p"): (1.7, SLOW_PICTURES),
    ("black", "20 s of interlaced 1080p"): (1.9, SLOW_PICTURES + ". The ratio depends on the processor: 1.0 and 1.5 were measured"),
    ("black", "20 s of 1080p in 4:2:2 with 10 bits"): (3.6, SLOW_PICTURES + ". The ratio depends on the processor: 1.6 and 2.8 were measured"),
    ("black", "20 s of 1080p with one key frame"): (2.6, SLOW_PICTURES),
    ("black", "20 s of Theora in 1080p"): (7.5, "the pictures are decoded one after the other, and ffmpeg's decoder has instructions that were written by hand for each kind of processor. The ratio depends on the processor: 4.1 was measured"),
    ("black", "2 s of uncompressed 1080p with 10 bits"): (2.6, "the samples are taken out of their words one by one, without instructions written by hand. The ratio depends on the processor: 1.3 was measured"),
    ("convert", "5 s of 1080p as a GIF of 480x270"): (2.2, "the finished animation is decoded and compared with the pictures. The ratio depends on the processor: 1.1 was measured"),
    ("convert", "5 s of 1080p as an animated PNG of 480x270"): (3.2, "the finished animation is decoded and compared with the pictures, and the pictures are compressed one after the other. The ratio depends on the processor: 1.8 was measured"),
    ("black", "20 s of HEVC in 1080p"): (11, SLOW_HEVC + ". OMVA also compares the checksum of each picture"),
    ("faults", "1 min of 1080p"): (3.9, SLOW_PICTURES + ". Every picture has to be decoded. The ratio depends on the processor: 2.0 to 3.1 were measured"),
    ("frame", "a picture 10 s behind the only key frame"): (2.4, SLOW_PICTURES),
    ("frame", "a picture in 20 s of HEVC in 1080p"): (3.0, SLOW_HEVC),
    ("black", "20 s of AV1 in 1080p"): (3.6, SLOW_AV1),
    ("frame", "a picture in 20 s of AV1 in 1080p"): (4.2, SLOW_AV1),
    ("black", "20 s of VP9 in 1080p"): (3.4, SLOW_AV1),
    ("frame", "a picture in 20 s of VP9 in 1080p"): (3.0, SLOW_AV1),
    ("black", "20 s of VP8 in 1080p"): (2.6, SLOW_AV1),
    ("frame", "a picture in 20 s of VP8 in 1080p"): (2.6, SLOW_AV1),
    ("black", "20 s of MPEG-2 in 1080p"): (3.2, SLOW_AV1),
    ("frame", "a photo of 12 megapixels as PNG"): (2.8, SLOW_PHOTOS),
    ("frame", "a PNG of 12 megapixels as JPEG"): (4.5, SLOW_PHOTOS),
    ("frame", "a photo of 12 megapixels as TIFF"): (18, "each sample passes through a real number, on one thread, and the file is read back and compared. ffmpeg packs the bytes by a simpler method, which finds only equal neighbours"),
    ("convert", "5 s of 1080p as 720p"): (2.4, SLOW_ENCODING),
    ("convert", "5 s of 1080p with a fade and stronger colours"): (6, SLOW_FILTERS),
    ("convert", "subtitles drawn into 5 s of 1080p"): (2.4, SLOW_ENCODING),
    ("convert", "the sound of 1 min of 1080p as AC-3"): (14, "the sound is decoded on one thread, encoded on one thread, and decoded again twice. The ratio depends on the processor: 7.6 was measured"),
    ("convert", "5 s of 1080p as VP8"): (9.5, SLOW_CODECS + ". libvpx has vector instructions written by hand. The ratio depends on the processor: 5.0 was measured"),
    ("convert", "5 s of 1080p as FFV1"): (14, SLOW_CODECS + ". The ratio depends on the processor: 7.6 was measured"),
    ("convert", "5 s of 1080p as Motion JPEG"): (30, SLOW_CODECS + ". The ratio depends on the processor: 16.7 was measured"),
    ("convert", "5 s of 1080p as Hap"): (30, SLOW_CODECS + ". The ratio depends on the processor: 16.2 was measured"),
    ("convert", "5 s of 1080p as uncompressed pictures with 10 bits"): (20, SLOW_CODECS + ". The ratio depends on the processor: 11.2 was measured"),
}
LARGE_CODECS = "several pictures are encoded at once, each with 16 bits for a sample, and with what a decoder makes of it"
LARGE_AV1 = "black decodes the parts behind several key frames at once, and each of them keeps its own references"
LARGER = {
    ("black", "1 min of 1080p"): (1.4, "each thread has a decoder of its own, with the pictures that it refers to"),
    ("black", "20 s of 1080p in 4:2:2 with 10 bits"): (1.8, "each thread has a decoder of its own, with the pictures that it refers to"),
    ("black", "20 s of HEVC in 1080p"): (1.8, LARGE_AV1),
    ("frame", "a photo of 12 megapixels as PNG"): (2.6, "the pixels before and after the writing are in memory for the comparison"),
    ("frame", "a photo of 12 megapixels as TIFF"): (2.8, "the samples are real numbers in memory, before the writing and after it"),
    ("frame", "a PNG of 12 megapixels as JPEG"): (1.6, "the same, and the pixels are read with 16 bits each"),
    ("black", "20 s of Theora in 1080p"): (1.5, LARGE_AV1),
    ("convert", "5 s of 1080p as a GIF of 480x270"): (2.0, "all pictures of the animation are in memory until they have been compared"),
    ("convert", "5 s of 1080p as an animated PNG of 480x270"): (2.1, "all pictures of the animation are in memory until they have been compared"),
    ("black", "20 s of AV1 in 1080p"): (3.4, LARGE_AV1),
    ("black", "20 s of VP9 in 1080p"): (2.7, LARGE_AV1),
    ("black", "20 s of VP8 in 1080p"): (1.7, LARGE_AV1),
    ("convert", "5 s of 1080p as VP8"): (2.5, LARGE_CODECS),
    ("convert", "5 s of 1080p as Motion JPEG"): (1.9, LARGE_CODECS),
    ("convert", "5 s of 1080p as Hap"): (2.9, LARGE_CODECS),
}

# How many times as large as those of ffmpeg OMVA's movies may be at the same quality, by
# PSNR, SSIM and VMAF. Each run gives the same values. If the encoder gets better, they
# have to be lowered here, so that nothing of it can be lost again unnoticed.
LARGER_FILES = "OMVA's encoder has no plan for how to divide the bits within a picture"
SIZES = {
    "a camera that turns": (0.73, 0.79, 0.61),
    "things that pass each other": (0.96, 1.06, 0.99),
    "a grainy film": (0.77, 0.74, 0.98),
    "somebody in front of a camera that stands still": (0.83, 0.90, 0.74),
    "slides with text": (0.76, 0.64, 0.79),
    "a zoom into fine detail": (0.95, 1.08, 1.09),
}
SIZE_MARGIN = 0.02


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
            for ask in [COMPONENTS[name], *MORE.get(name, [])]:
                ask(scores[-1], folder)
            for what, *job in JOBS[name]:
                jobs.append((name, what, stopwatch.job(name, folder, *job)))
                sides = ["{time:.2f} s, {memory:.0f} MB".format(**side) for side in jobs[-1][2]]
                print(f"  {what}: {sides[0]}; ffmpeg {sides[1]}", flush=True)
        ratios = {}
        if "convert" in chosen:
            print("sizes", flush=True)
            ratios = sizes.curves(folder, os.path.join(PROGRAMS, "convert"))
            for name, values in ratios.items():
                print(f"  {name}: {', '.join(f'{value:.3f} times by {measure}' for value, measure in zip(values, sizes.MEASURES))}", flush=True)
    axes = [Axis("time", "s", "{:.2f}", 0.01, LEAST_SECONDS, TIME_MARGIN, SLOWER, "faster", "slower"),
            Axis("memory", "MB", "{:.0f}", stopwatch.least, 0, MEMORY_MARGIN, LARGER, "less", "more")]
    reasons, failures = judge(scores, jobs, axes, ratios)
    print("\n" + "\n".join(tables(scores, jobs, axes, ratios, lambda text: text)))
    print("\nWhere OMVA is behind:\n\n" + "\n".join(reasons or ["- nowhere"]))
    print("".join(f"\nFAIL {failure}" for failure in failures) or "\nOK: behind only where the list says so")
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("\n".join([*tables(scores, jobs, axes, ratios, JAPANESE.__getitem__), "", JAPANESE["reasons"], "",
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


def judge(scores, jobs, axes, ratios):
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
    worst = max((value for values in ratios.values() for value in values), default=1)
    if worst > 1 + SIZE_MARGIN:
        reasons.append(f"- convert: files are up to {worst:.2f} times as large at the same quality: {LARGER_FILES}")
    for name, values in ratios.items():
        for measure, value, limit in zip(sizes.MEASURES, values, SIZES[name]):
            if value > limit + SIZE_MARGIN:
                failures.append(f"convert: {name}: {value:.3f} times the size of ffmpeg's file at the same {measure}, accepted are {limit}")
            elif value < limit - SIZE_MARGIN:
                failures.append(f"convert: {name}: {value:.3f} times the size of ffmpeg's file at the same {measure} is better than {limit}, so lower it in SIZES")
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


def tables(scores, jobs, axes, ratios, t):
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
    if ratios:
        lines += ["", f"| {t('size of a movie at the same quality, ffmpeg = 1')} | {' | '.join(sizes.MEASURES)} |", "|---|---|---|---|"]
        lines += [f"| {t(name)} | {' | '.join(f'{value:.2f}' for value in values)} |" for name, values in ratios.items()]
    lines += ["", f"| {t('right answers')} | OMVA | ffmpeg | {t('questions')} |", "|---|---|---|---|"]
    lines += [f"| {score.component} | {count([answers[1:] for answers in score.answers], 'right')} | {len(score.answers)} |" for score in scores]
    lines += ["", f"| {t('what ffmpeg lists')} | ffmpeg | {t('OMVA can do it too')} |", "|---|---|---|"]
    return lines + [f"| {t(what)} | {listed} | {ours} |" for what, listed, ours in map(extent, COUNTERPARTS)]


if __name__ == "__main__":
    sys.exit(main())
