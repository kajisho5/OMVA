#!/usr/bin/env python3
"""OMVA and Apple's software have to find the same sound and pictures in the same file.

Apple's encoder gets a signal that is known beforehand: a quiet tone with
clicks. decode has to give it back from the first sample to the last. So has
AVFoundation, the framework behind Apple's players, for every file that the
other components make of it.

What the components cut and join has to show the same pictures at the same
times as the file they come from.

Runs on macOS only. It needs afconvert, which is part of the system, and the
compiler for Swift.

Run: python3 tests/apple/run_tests.py [<programs> [<folder of tests/systems>]]
"""
import array
import json
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import wave

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))

COUNT, CLICKS = 52920, [1000, 20000, 52000]
# What afconvert makes of it at 44.1 kHz: 54 frames with 2112 samples in front.
FRONT, WHOLE = 2112, 54 * 1024

failures = []


def check(name, is_right, detail=""):
    print("OK  " if is_right else "FAIL", name, "" if is_right else detail, flush=True)
    if not is_right:
        failures.append(name)


def run(*command):
    done = subprocess.run(command, capture_output=True, text=True, timeout=120)
    if done.returncode:
        raise RuntimeError(f"{' '.join(command)}: exit {done.returncode}: {(done.stdout + done.stderr)[:600]}")
    return done.stdout


# ===================== Boxes =====================

AROUND = (b"moov", b"trak", b"mdia", b"minf", b"stbl", b"udta", b"ilst")


def tree(d):
    """The boxes in `d`: type, content, and the boxes in it instead if it holds any."""
    at, boxes = 0, []
    while at + 8 <= len(d):
        size, typ = struct.unpack(">I4s", d[at:at + 8])
        content = d[at + 8:at + size]
        head = 4 if typ == b"meta" else 0
        inner = tree(content[head:]) if typ in AROUND or typ == b"meta" else None
        boxes.append([typ, content[:head] if inner is not None else content, inner])
        at += size
    return boxes


def built(boxes):
    contents = [(typ, content + (b"" if inner is None else built(inner))) for typ, content, inner in boxes]
    return b"".join(struct.pack(">I4s", len(content) + 8, typ) + content for typ, content in contents)


def find(boxes, *types):
    box = next(b for b in boxes if b[0] == types[0])
    return box if len(types) == 1 else find(box[2], *types[1:])


def altered(source, path, edits=None, groups=False, item=True):
    """Write a copy of a file by afconvert with other statements about its sound."""
    with open(source, "rb") as f:
        boxes = tree(f.read())
    before = media_at(boxes)
    track = find(boxes, b"moov", b"trak")
    table = find(track[2], b"mdia", b"minf", b"stbl")
    if groups:
        table[2] += [[b"sgpd", bytes.fromhex("01000000726f6c6c0000000200000001ffff"), None],
                     [b"sbgp", bytes.fromhex("00000000726f6c6c000000010000003600000001"), None]]
    if edits:
        entries = b"".join(struct.pack(">IiI", length, start, 0x10000) for length, start in edits)
        track[2].insert(1, [b"edts", built([[b"elst", struct.pack(">II", 0, len(edits)) + entries, None]]), None])
    if not item:
        items = find(boxes, b"moov", b"udta", b"meta", b"ilst")
        items[2] = [b for b in items[2] if b[0] != b"----"]
    offsets = find(table[2], b"stco")
    moved = [at + media_at(boxes) - before for at in struct.unpack(f">{len(offsets[1]) // 4}I", offsets[1])[2:]]
    offsets[1] = offsets[1][:8] + struct.pack(f">{len(moved)}I", *moved)
    with open(path, "wb") as f:
        f.write(built(boxes))
    return path


def media_at(boxes):
    return len(built(boxes[:[b[0] for b in boxes].index(b"mdat")]))


# ===================== Sound =====================

def write_wav(path, samples, rate, channels):
    with wave.open(path, "wb") as w:
        w.setparams((channels, 2, rate, 0, "NONE", ""))
        w.writeframes(samples.tobytes())


def signal():
    tone = [0.1 * math.sin(2 * math.pi * 440 * i / 44100) for i in range(COUNT)]
    return array.array("h", (round(32767 * (0.8 if i in CLICKS else value * side))
                             for i, value in enumerate(tone) for side in (0.5, 1)))


def noisy(rate, channels):
    """Two seconds of rising tones, noise and attacks."""
    chance = random.Random(1)
    level, samples = [0.0] * channels, array.array("h")
    for i in range(2 * rate):
        t = i / rate
        attack = 0.4 * math.exp(-60 * (4 * t % 1)) * math.sin(2 * math.pi * 3000 * t)
        for c in range(channels):
            level[c] = 0.95 * level[c] + 0.05 * chance.uniform(-1, 1)
            value = 0.2 * math.sin(2 * math.pi * (200 + 900 * t * (c + 1)) * t) + level[c] + attack
            samples.append(max(-32767, min(32767, round(20000 * value))))
    return samples


def clicks(samples, channels):
    """Where the samples of the first channel are far louder than the tone."""
    left = samples[::channels]
    found = []
    for at in sorted((i for i, value in enumerate(left) if abs(value) > 0.3 * 32767), key=lambda i: -abs(left[i])):
        if all(abs(at - other) > 1000 for other in found):
            found.append(at)
    return sorted(found)


class Sound:
    """The sound of a file, in steps of 16 bits, as decode and AVFoundation read it."""

    def __init__(self, path):
        with tempfile.TemporaryDirectory() as work:
            wav, floats = os.path.join(work, "a.wav"), os.path.join(work, "a.f32")
            self.report = json.loads(run(f"{PROGRAMS}/decode", path, "--output", wav))["decode"]
            with wave.open(wav) as w:
                self.channels, self.rate, width = w.getnchannels(), w.getframerate(), w.getsampwidth()
                data = w.readframes(w.getnframes())
            # Of sound with 24 bits, the upper 16. The others are 0 in all tests.
            self.is_16_bit = width == 2 or not any(data[::width])
            self.omva = array.array("h", data if width == 2 else bytes(b for i, b in enumerate(data) if i % width >= width - 2))
            run(READ, path, floats)
            with open(floats, "rb") as f:
                read = array.array("f", f.read())
            self.apple = array.array("f", (max(-1, min(1, value)) * 32767 for value in read))
        # Apple's software plays silence until a sound begins that is late.
        self.omva = array.array("h", bytes(2 * self.channels * round(self.report["start_time"] * self.rate))) + self.omva

    def lengths(self):
        return [len(samples) // self.channels for samples in (self.omva, self.apple)]

    def distance(self):
        """The largest difference between the two."""
        return max((abs(a - b) for a, b in zip(self.omva, self.apple)), default=0)


def compare(name, path, count, at):
    """Both have to find `count` samples with clicks at the places `at`."""
    sound = Sound(path)
    found = [clicks(samples, sound.channels) for samples in (sound.omva, sound.apple)]
    check(name, sound.lengths() == [count] * 2 and found == [at] * 2 and sound.distance() <= 1,
          f"decode and Apple: {sound.lengths()} samples instead of {count}, clicks at {found} instead of {at}, "
          f"{sound.distance():.2f} steps apart")
    return sound


# ===================== The tests =====================

def encoder():
    """What decode makes of files by Apple's encoder, sample by sample."""
    for rate, channels, bits in ((44100, 2, 128), (48000, 2, 64), (48000, 1, 64), (32000, 2, 96), (22050, 1, 32),
                                 (44100, 2, 256), (16000, 1, 24), (8000, 1, 16), (96000, 2, 256)):
        write_wav("noisy.wav", noisy(rate, channels), rate, channels)
        for form, extension, source in (("m4af", "m4a", "itunsmpb"), ("mp4f", "mp4", "edit_list")):
            run("afconvert", "-f", form, "-d", "aac", "-b", str(1000 * bits), "noisy.wav", f"noisy.{extension}")
            sound = Sound(f"noisy.{extension}")
            # With few bits, Apple's encoder lowers the sample rate.
            check(f"{rate} Hz, {channels} channels, {bits} kbit/s, {extension}",
                  sound.lengths() == [2 * sound.rate] * 2 and sound.distance() <= 1 and sound.report["trim_source"] == source,
                  f"{sound.lengths()} samples at {sound.rate} Hz, {sound.distance():.2f} steps apart, {sound.report['trim_source']}")


def statements():
    """Each way to state where the recording lies (movie-model-spec.md §4.1)."""
    everything, late = [(WHOLE, 0)], [at + FRONT for at in CLICKS]
    for name, statement, count, at in (
        ("the item", {}, COUNT, CLICKS),
        ("the item, and an edit list that plays everything", {"edits": everything}, COUNT, CLICKS),
        ("the item, and an edit list of the same length", {"edits": [(COUNT, 0)]}, COUNT, CLICKS),
        ("the item, and an edit list that plays a part", {"edits": [(20500, 0)]}, 20500, [1000, 20000]),
        ("the item and sample groups", {"groups": True}, COUNT, CLICKS),
        ("an edit list and sample groups", {"edits": [(COUNT, FRONT)], "groups": True, "item": False}, COUNT, CLICKS),
        ("everything, with sample groups", {"edits": everything, "groups": True}, WHOLE, late),
        ("a part, with sample groups", {"edits": [(20500, 2000)], "groups": True}, 20500, [1112, 20112]),
        ("two parts", {"edits": [(10000, FRONT), (10000, 21112)], "groups": True}, 20000, [1000, 11000]),
        ("a pause in front", {"edits": [(4410, -1), (20500, FRONT)], "groups": True}, 24910, [5410, 24410]),
    ):
        try:
            compare(name, altered("known.m4a", "altered.m4a", **statement), count, at)
        except RuntimeError as e:
            check(name, False, str(e))


def writers():
    """The outputs of the components, from both kinds of files by afconvert."""
    def write(component, *arguments):
        run(f"{PROGRAMS}/{component}", *arguments, "--output", f"{component}.m4a", "--overwrite")
        return f"{component}.m4a"

    for source in ("known.m4a", "known.mp4"):
        for component in ("remux", "extract"):
            compare(f"{component} of {source}", write(component, source), COUNT, CLICKS)
        compare(f"join of {source}", write("join", source, source, source), 3 * COUNT,
                [at + k * COUNT for k in range(3) for at in CLICKS])
        compare(f"cut of a join of {source}", write("cut", "join.m4a", "--start", "1.0", "--end", "1.6"), 26460,
                [7900, COUNT + 1000 - 44100])
        compare(f"start of {source}", write("cut", source, "--start", "0", "--end", "0.3"), 13230, [1000])
        compare(f"middle of {source}", write("cut", source, "--start", "0.2", "--end", "0.9"), 30870, [11180])
        os.replace("cut.m4a", "part.m4a")
        compare(f"join with a part of {source}", write("join", "part.m4a", source), 30870 + COUNT,
                [11180] + [30870 + at for at in CLICKS])


def lossless():
    """FLAC by Apple's encoder has to come back without any change. What the components make of it has to be the same for
    Apple's decoder."""
    for rate, channels in ((44100, 2), (48000, 1), (96000, 2)):
        known = noisy(rate, channels)
        write_wav("noisy.wav", known, rate, channels)
        for form, extension in (("flac", "flac"), ("mp4f", "mp4")):
            name = f"FLAC in .{extension}, {rate} Hz, {channels} channels"
            run("afconvert", "-f", form, "-d", "flac", "noisy.wav", f"noisy.{extension}")
            sound = Sound(f"noisy.{extension}")
            check(name, sound.omva == known and sound.lengths() == [2 * rate] * 2 and sound.distance() <= 1,
                  f"{sound.lengths()} samples, {sound.distance():.2f} steps apart, the same: {sound.omva == known}")
            for component, more, first, count in (("remux", [], 0, 2 * rate), ("cut", ["--start", "0.3", "--duration", "1.1"],
                                                                               round(0.3 * rate), round(1.1 * rate))):
                made = f"{component}.mp4"
                run(f"{PROGRAMS}/{component}", f"noisy.{extension}", *more, "--output", made, "--overwrite")
                sound, expected = Sound(made), known[first * channels:(first + count) * channels]
                check(f"{component} of {name}", sound.omva == expected and sound.lengths() == [count] * 2 and sound.distance() <= 1,
                      f"{sound.lengths()} samples instead of {count}, {sound.distance():.2f} steps apart, the same: {sound.omva == expected}")


def sound_codecs():
    """The codecs into which convert turns sound, for Apple's decoders."""
    rate, channels = 48000, 2
    known = noisy(rate, channels)
    write_wav("noisy.wav", known, rate, channels)
    run("afconvert", "-f", "mp4f", "-d", "flac", "noisy.wav", "noisy.mp4")
    for codec, extension, is_same in (
        ("pcm_s16le", "mov", True), ("pcm_s24be", "mov", True), ("pcm_f32le", "mov", False), ("pcm_s24le", "mp4", True),
        ("alaw", "mov", False), ("mulaw", "mov", False), ("adpcm_ima_qt", "mov", False), ("adpcm_ms", "mov", False), ("adpcm_ima_wav", "mov", False),
        ("aac", "mp4", False), ("ac3", "mov", False),
    ):
        made, name = f"coded.{extension}", f"convert to {codec} in .{extension}"
        run(f"{PROGRAMS}/convert", "noisy.mp4", "--sound-codec", codec, "--output", made, "--overwrite")
        try:
            sound = Sound(made)
        except RuntimeError as e:
            check(name, False, str(e))
            continue
        check(f"{name}: length", sound.lengths() == [2 * rate] * 2, f"{sound.lengths()} samples")
        # Decoders of AAC and AC-3 fill some bands with noise of their own.
        if codec not in ("aac", "ac3"):
            # Microsoft divides the sum of a prediction by 256 as C does, toward zero, and Apple's
            # decoder rounds it down. A calculation with that rounding has the same distance
            # from decode at most, 71.92.
            most = 72 if codec == "adpcm_ms" else 1
            check(f"{name}: samples", sound.distance() <= most and (sound.omva == known and sound.is_16_bit or not is_same), f"{sound.distance():.2f} steps apart")


def other_encoders(folder):
    """The files that tests/systems keeps: made by ffmpeg, some with pictures."""
    with open(os.path.join(folder, "results.json"), encoding="utf-8") as f:
        results = json.load(f)
    for number, result in enumerate(results):
        name = next((name for name in result["outputs"] if name.endswith((".mp4", ".m4a"))), None)
        streams = json.loads(result["report"]).get("streams", []) if name else []
        # A part of a movie can lie where its sound plays nothing.
        if not any(stream["codec_name"] == "aac" and stream["samples"] > 0 for stream in streams):
            continue
        kept = next(kept for kept in os.listdir(os.path.join(folder, "outputs")) if kept.startswith(f"{number:03}-"))
        try:
            sound = Sound(os.path.join(folder, "outputs", kept))
        except RuntimeError as e:
            check(" ".join(result["command"]), False, str(e))
            continue
        # The decoders fill some bands with noise of their own.
        ours, theirs = (samples[::sound.channels] for samples in (sound.omva, sound.apple))
        middle = range(1024, min(len(ours), len(theirs)) - 1024, 3)
        lags = (-1024, -64, -2, -1, 0, 1, 2, 64, 1024)
        lag = min(lags, key=lambda lag: sum((ours[i] - theirs[i + lag]) ** 2 for i in middle))
        check(" ".join(result["command"]), sound.lengths()[0] == sound.lengths()[1] and lag == 0,
              f"{sound.lengths()} samples, {lag} samples apart")


class Pictures:
    """The pictures of a file as AVFoundation reads them one after the other, and
    shows them at the times `at`."""

    def __init__(self, path, at):
        lines = [line.split(" ", 2) for line in run(PICTURES, path, *(f"{time:.6f}" for time in at)).splitlines()]
        self.is_playable = lines[0] == ["playable", "true"]
        self.duration = float(lines[1][1])
        self.read = [(float(time), digest) for kind, time, digest in lines[2:] if kind == "read"]
        self.shown = [digest for kind, _, digest in lines[2:] if kind == "shown"]


def pictures(folder):
    """Cuts and joins of movies whose pictures are all different, 30 a second."""
    def program(component, output, *arguments):
        return json.loads(run(f"{PROGRAMS}/{component}", *arguments, "--output", output, "--overwrite"))

    def numbers(times):
        """The pictures and their times, short enough for a message."""
        return " ".join(f"{number}@{time:.4f}" for time, number in times)

    for source in ("moving.mp4", "moving.mov", "hevc.mp4", "early.mp4"):
        path, extension = os.path.join(folder, source), source[-4:]
        whole = Pictures(path, [(number + 0.5) / 30 for number in range(180)])
        by_reading = {digest: number for number, (_, digest) in enumerate(whole.read)}
        by_showing = {digest: number for number, digest in enumerate(whole.shown)}
        # With HEVC, AVFoundation returns one and the same image for the last pictures in
        # front of the key frames if they are asked for by their time. It does so
        # for the file as ffmpeg wrote it. Reading tells all pictures apart.
        check(f"{source} has 180 pictures", len(by_reading) == 180 and len(by_showing) >= 170,
              f"{len(by_reading)} read, {len(by_showing)} shown")

        def compare(name, path, parts):
            """`parts`: the time in the file, the first picture and the number of pictures of each part."""
            expected = [(at + k / 30, first + k) for at, first, count in parts for k in range(count)]
            found = Pictures(path, [time + 1 / 60 for time, _ in expected])
            read = [(time, by_reading.get(digest, "?")) for time, digest in found.read]
            shown = [(time, by_showing.get(digest, "?")) for (time, _), digest in zip(expected, found.shown)]
            as_before = [(time, by_showing[whole.shown[number]]) for time, number in expected]
            is_same = len(read) == len(expected) and all(
                abs(a[0] - b[0]) < 0.001 and a[1] == b[1] for a, b in zip(read, expected))
            length = expected[-1][0] + 1 / 30
            check(f"{name} of {source}",
                  found.is_playable and is_same and shown == as_before and abs(found.duration - length) < 0.001,
                  f"playable: {found.is_playable}, {found.duration} s\n    expected {numbers(expected)}"
                  f"\n    read     {numbers(read)}\n    shown    {numbers(shown)}")

        # The key frames are at every second. 3.21 lies within picture 96.
        for name, start, first, count in (("at a key frame", "2", 60, 45), ("between key frames", "3.21", 96, 45),
                                          ("within the first group", "0.54", 16, 45)):
            program("cut", f"part{extension}", path, "--start", start, "--duration", "1.49")
            compare(f"cut {name}", f"part{extension}", [(0, first, count)])
        program("cut", f"part{extension}", path, "--start", "3.21", "--duration", "1.49", "--lead-in", "show")
        compare("cut with its lead-in", f"part{extension}", [(0, 90, 51)])

        parts, at = [], 0
        for number, (start, first, count) in enumerate((("0.54", 16, 20), ("3.21", 96, 25), ("2", 60, 30))):
            program("cut", f"{number}{extension}", path, "--start", start, "--duration", f"{count / 30 - 0.01:.3f}")
            parts.append((at, first, count))
            at += count / 30
        program("join", f"joined{extension}", *(f"{number}{extension}" for number in range(3)))
        compare("join of three cuts", f"joined{extension}", parts)
        program("join", f"joined{extension}", path, f"1{extension}")
        compare("join of the movie and a cut", f"joined{extension}", [(0, 0, 180), (6, 96, 25)])


def other_tracks(folder):
    """Subtitles, chapters and the timecode of a movie, in what the components
    make of it. The movie is 6 s long."""
    lines = [(1, 3.5, "One"), (4, 5, "字幕")]
    marks = [(0, 2, "Opening"), (2, 4, "第2章"), (4, 6, "End")]

    def part(entries, start, end, at=0):
        """What of `entries` lies between `start` and `end`, if that is played from `at` on."""
        return [(max(a, start) - start + at, min(b, end) - start + at, text) for a, b, text in entries if a < end and b > start]

    for source, kind, entries in (("subtitles.mp4", "subtitle", lines), ("marked.mp4", "chapter", marks), ("timecode.mov", "timecode", [])):
        path, extension = os.path.join(folder, source), source[-4:]
        whole, cut, joined = ((name, f"{name}{extension}") for name in ("remux", "cut", "join"))
        run(f"{PROGRAMS}/remux", path, "--output", whole[1], "--overwrite")
        # The picture 96 is on the screen at 3.21 s. The last one is the picture 140.
        run(f"{PROGRAMS}/cut", path, "--start", "3.21", "--duration", "1.49", "--output", cut[1], "--overwrite")
        run(f"{PROGRAMS}/join", cut[1], path, "--output", joined[1], "--overwrite")
        first = part(entries, 3.2, 4.7)
        for (name, made), expected in (((source, path), entries), (whole, entries), (cut, first),
                                       (joined, first + part(entries, 0, 6, 1.5))):
            found = [line.split(" ", 3) for line in run(TRACKS, made).splitlines()]
            found = [(float(a), float(b), text) for name, a, b, text in found if name == kind]
            if kind == "timecode":
                # It counts pictures from the beginning of its sample. 01:00:00:00 is 108000.
                expected = 108000 if made in (path, whole[1]) else 108096
                counts = [int(text) + round(30 * (begin - at)) for begin, at, text in found]
                is_right = counts[:1] == [expected]
            else:
                is_right = len(found) == len(expected) and all(
                    abs(a[0] - b[0]) < 0.002 and abs(a[1] - b[1]) < 0.002 and a[2] == b[2] for a, b in zip(found, expected))
            check(f"{kind} of {name} of {source}", is_right, f"{found} instead of {expected}")

    # Subtitles that convert adds.
    texts = os.path.join(folder, "lines.srt")
    for source in ("moving.mp4", "moving.mov", "mono.m4a"):
        made = f"convert{source[-4:]}"
        if source == "mono.m4a":
            # A file without pictures only gets another volume.
            run(f"{PROGRAMS}/convert", os.path.join(folder, source), "--gain", "-3", "--output", made, "--overwrite")
            before, after = (Sound(path) for path in (os.path.join(folder, source), made))
            level = [math.sqrt(sum(value * value for value in sound.apple) / len(sound.apple)) for sound in (before, after)]
            check(f"volume of {source}", after.lengths() == before.lengths() and abs(20 * math.log10(level[1] / level[0]) + 3) < 0.05,
                  f"{after.lengths()} samples instead of {before.lengths()}, {level[1]:.1f} instead of {level[0]:.1f}")
            continue
        run(f"{PROGRAMS}/convert", os.path.join(folder, source), "--subtitles", texts, "--language", "jpn", "--gain", "-3",
            "--output", made, "--overwrite")
        found = [line.split(" ", 3) for line in run(TRACKS, made).splitlines()]
        read = [(float(a), float(b), text) for name, a, b, text in found if name == "subtitle"]
        offered = [text for name, _, _, text in found if name == "option"]
        check(f"subtitles added to {source}", read == lines and offered in (["ja"], ["jpn"]), f"{read}, offered: {offered}")


def sizes(folder):
    """Pictures that convert makes in another size: Apple's decoder has to give the same samples as OMVA's, and
    Apple's players have to show them in the shape of the input, at the same times."""
    for source, size, stored, shown in (
        ("moving.mp4", "640x360", (640, 360), (640, 360)), ("moving.mov", "214x120", (214, 120), (214, 120)),
        ("early.mp4", "x96", (170, 96), (170, 96)), ("subtitles.mp4", "480x", (480, 270), (480, 270)),
        ("wide.mov", "x288", (512, 288), (512, 288)), ("upright.mp4", "270x", (480, 270), (270, 480)),
        ("large.mp4", "1280x720", (1280, 720), (1280, 720)),
    ):
        path, made = os.path.join(folder, source), f"sized{source[-4:]}"
        report = json.loads(run(f"{PROGRAMS}/convert", path, "--size", size, "--output", made, "--overwrite"))
        before, after = (Pictures(file, []) for file in (path, made))
        times = [[time for time, _ in pictures.read] for pictures in (before, after)]
        is_same = len(times[0]) == len(times[1]) and all(abs(a - b) < 0.001 for a, b in zip(*times))
        check(f"{source} in the size {size}: times", after.is_playable and is_same,
              f"playable: {after.is_playable}, {len(times[0])} pictures became {len(times[1])}: {times}")

        facts = {file: dict(line.split(" ", 1) for line in run(PLANES, file).splitlines()) for file in (path, made)}
        # What Apple's players do with a header that only repeats the stored size.
        print("     ", source, facts[path], "->", facts[made])
        size_of = {name: tuple(map(float, value.split())) for name, value in facts[made].items() if name != "digest"}
        check(f"{source} in the size {size}: shape", size_of["stored"] == size_of["shaped"] == size_of["natural"] == stored
              and size_of["shown"] == shown, f"{size_of}")
        decoded = next(done for done in report["checks"] if done["name"] == "pictures.decoded")["actual"]
        check(f"{source} in the size {size}: samples", facts[made]["digest"] == decoded, f"{facts[made]['digest']} instead of {decoded}")


def reshaped(folder):
    """Parts, turned pictures and another rate. Apple's players have to show them in the size that the report states."""
    for source, request, rate in (
        ("moving.mp4", "--turn 90", None), ("upright.mp4", "--upright", None), ("moving.mov", "--fit 300x300 --mirror", None),
        ("upright.mp4", "--crop 120x200+40+60 --turn 270", None), ("moving.mp4", "--rate 24", 24), ("moving.mov", "--rate 59.94", 60000 / 1001),
    ):
        path, made = os.path.join(folder, source), f"reshaped{source[-4:]}"
        report = json.loads(run(f"{PROGRAMS}/convert", path, *request.split(), "--output", made, "--overwrite"))
        before, after = (Pictures(file, []) for file in (path, made))
        times = [time for time, _ in after.read]
        expected = [number / rate for number in range(round(6 * rate))] if rate else [time for time, _ in before.read]
        is_same = len(times) == len(expected) and all(abs(a - b) < 0.001 for a, b in zip(times, expected))
        check(f"{source} with {request}: times", after.is_playable and is_same and abs(after.duration - before.duration) < 0.002,
              f"playable: {after.is_playable}, {before.duration} s became {after.duration} s, {len(expected)} pictures expected: {times}")
        facts = dict(line.split(" ", 1) for line in run(PLANES, made).splitlines())
        shown = "x".join(f"{float(number):.0f}" for number in facts["shown"].split())
        check(f"{source} with {request}: size", shown == report["pictures"]["size"], f"{facts} instead of {report['pictures']['size']}")
        if report["pictures"]["action"] == "turned":
            check(f"{source} with {request}: samples", before.read == after.read, "other samples")
        else:
            decoded = next(done for done in report["checks"] if done["name"] == "pictures.decoded")["actual"]
            check(f"{source} with {request}: samples", facts["digest"] == decoded, f"{facts['digest']} instead of {decoded}")


def picture_codecs(folder):
    """The codecs into which convert turns pictures, as far as macOS has decoders for them."""
    path = os.path.join(folder, "moving.mov")
    before = Pictures(path, [])
    for codec, extension in (("rawvideo", "mov"), ("v210", "mov"), ("mjpeg", "mov"), ("mjpeg", "mp4")):
        made, name = f"coded.{extension}", f"convert to {codec} in .{extension}"
        report = json.loads(run(f"{PROGRAMS}/convert", path, "--picture-codec", codec, "--output", made, "--overwrite"))
        try:
            after = Pictures(made, [])
        except RuntimeError as e:
            check(name, False, str(e))
            continue
        times = [[time for time, _ in pictures.read] for pictures in (before, after)]
        check(f"{name}: times", len(times[0]) == len(times[1]) and all(abs(a - b) < 0.001 for a, b in zip(*times)),
              f"playable: {after.is_playable}, {len(times[0])} pictures became {len(times[1])}")
        # These formats keep the brightness as it is.
        if codec in ("rawvideo", "v210"):
            same = sum(a == b for (_, a), (_, b) in zip(before.read, after.read))
            check(f"{name}: brightness", same == len(before.read), f"{same} of {len(before.read)} pictures are the same")
        facts = dict(line.split(" ", 1) for line in run(PLANES, made).splitlines())
        shown = "x".join(f"{float(number):.0f}" for number in facts["shown"].split())
        check(f"{name}: size", shown == report["pictures"]["size"], f"{facts} instead of {report['pictures']['size']}")


def drawn(folder):
    """Subtitles that convert draws with a font of macOS. Apple's decoder has to give the same samples as OMVA's, at the same times."""
    for source in ("moving.mp4", "wide.mov", "upright.mp4"):
        path, made = os.path.join(folder, source), f"drawn{source[-4:]}"
        with open("drawn.vtt", "w", encoding="utf-8") as f:
            f.write("WEBVTT\n\n00:00.500 --> 00:01.500\n字幕の表示\nTwo lines\n")
        report = json.loads(run(f"{PROGRAMS}/convert", path, "--draw-subtitles", "drawn.vtt", "--font",
                                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf", "--output", made, "--overwrite"))
        print("     ", source, report["drawn_subtitles"])
        times = [[time for time, _ in Pictures(file, []).read] for file in (path, made)]
        check(f"subtitles drawn into {source}: times", len(times[0]) == len(times[1]) and all(abs(a - b) < 0.001 for a, b in zip(*times)), f"{times}")
        digest = dict(line.split(" ", 1) for line in run(PLANES, made).splitlines())["digest"]
        decoded = next(done for done in report["checks"] if done["name"] == "pictures.decoded")["actual"]
        check(f"subtitles drawn into {source}: samples", digest == decoded, f"{digest} instead of {decoded}")


def main():
    write_wav("known.wav", signal(), 44100, 2)
    run("afconvert", "-f", "m4af", "-d", "aac", "-b", "128000", "known.wav", "known.m4a")
    run("afconvert", "-f", "mp4f", "-d", "aac", "-b", "128000", "known.wav", "known.mp4")
    encoder()
    statements()
    writers()
    lossless()
    sound_codecs()
    if len(sys.argv) > 2:
        other_encoders(FOLDER)
        pictures(FOLDER)
        other_tracks(FOLDER)
        sizes(FOLDER)
        reshaped(FOLDER)
        drawn(FOLDER)
        picture_codecs(FOLDER)
    print(f"{len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    PROGRAMS = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "target", "release"))
    FOLDER = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory() as work:
        READ = os.path.join(work, "read")
        run("xcrun", "swiftc", "-O", os.path.join(HERE, "read.swift"), "-o", READ)
        PICTURES = os.path.join(work, "pictures")
        run("xcrun", "swiftc", "-O", os.path.join(HERE, "pictures.swift"), "-o", PICTURES)
        TRACKS = os.path.join(work, "tracks")
        run("xcrun", "swiftc", "-O", os.path.join(HERE, "tracks.swift"), "-o", TRACKS)
        PLANES = os.path.join(work, "planes")
        run("xcrun", "swiftc", "-O", os.path.join(HERE, "planes.swift"), "-o", PLANES)
        os.chdir(work)
        code = main()
        os.chdir(HERE)
    sys.exit(code)
