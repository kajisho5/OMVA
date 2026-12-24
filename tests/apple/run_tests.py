#!/usr/bin/env python3
"""OMVA and Apple's software have to find the same sound in the same file.

Apple's encoder gets a signal that is known beforehand: a quiet tone with
clicks. decode has to give it back from the first sample to the last. So has
AVFoundation, the framework behind Apple's players, for every file that the
other components make of it.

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
                self.channels, self.rate = w.getnchannels(), w.getframerate()
                self.omva = array.array("h", w.readframes(w.getnframes()))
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
            check(f"{rate} Hz, {channels} channels, {bits} kbit/s, {extension}",
                  sound.lengths() == [2 * rate] * 2 and sound.distance() <= 1 and sound.report["trim_source"] == source,
                  f"{sound.lengths()} samples, {sound.distance():.2f} steps apart, {sound.report['trim_source']}")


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


def other_encoders(folder):
    """The files that tests/systems keeps: made by ffmpeg, some with pictures."""
    with open(os.path.join(folder, "results.json"), encoding="utf-8") as f:
        results = json.load(f)
    for number, result in enumerate(results):
        name = next((name for name in result["outputs"] if name.endswith((".mp4", ".m4a"))), None)
        streams = json.loads(result["report"]).get("streams", []) if name else []
        if not any(stream["codec_name"] == "aac" for stream in streams):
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


def notes(folder):
    """What Apple's software does in cases for which nothing is required yet."""
    def note(name, f):
        try:
            print("note", name, f(), flush=True)
        except Exception as e:
            print("note", name, type(e).__name__, str(e)[:500], flush=True)

    def by_file_api(path):
        run("afconvert", "-f", "WAVE", "-d", "LEI16", path, "api.wav")
        with wave.open("api.wav") as w:
            samples = array.array("h", w.readframes(w.getnframes()))
            return len(samples) // w.getnchannels(), clicks(samples, w.getnchannels())

    def write(component, *arguments):
        run(f"{PROGRAMS}/{component}", *arguments, "--output", "n.m4a", "--overwrite")
        return by_file_api("n.m4a")

    for source in ("known.m4a", "known.mp4"):
        note(f"afconvert, {source}", lambda: by_file_api(source))
        note(f"afconvert, extract of {source}", lambda: write("extract", source))
        note(f"afconvert, middle of {source}", lambda: write("cut", source, "--start", "0.2", "--end", "0.9"))
        note(f"afconvert, join of {source}", lambda: write("join", source, source, source))
    for data in ("aac ", "aach", "aacp", "aacl", "aace", "alac"):
        def boxes_of(form):
            run("afconvert", "-f", form, "-d", data, "known.wav", "other.m4a")
            with open("other.m4a", "rb") as f:
                track = find(tree(f.read()), b"moov", b"trak")
            table = find(track[2], b"mdia", b"minf", b"stbl")
            found = [(typ.decode(), content.hex()[:80]) for typ, content, _ in track[2] + table[2] + find(track[2], b"mdia")[2]
                     if typ in (b"edts", b"sgpd", b"sbgp", b"stts", b"mdhd")]
            return found, Sound("other.m4a").lengths() if data in ("aac ",) else None
        note(f"{data} in mp4f", lambda: boxes_of("mp4f"))
        note(f"{data} in m4af", lambda: boxes_of("m4af"))

    def onset(samples, channels):
        left = samples[::channels]
        first = next(i for i, value in enumerate(left) if abs(value) > 600)
        pause = next(i for i in range(first + 44100, len(left), 16) if max(map(abs, left[i:i + 800])) < 60)
        return len(left), first, pause

    def movie(source, keep_edits, keep_groups, item):
        with open(os.path.join(folder, source), "rb") as f:
            boxes = tree(f.read())
        with open("known.m4a", "rb") as f:
            udta = find(tree(f.read()), b"moov", b"udta")
        track = next(b for b in find(boxes, b"moov")[2] if b[0] == b"trak" and b"soun" in built([b]))
        table = find(track[2], b"mdia", b"minf", b"stbl")
        if not keep_edits:
            track[2] = [b for b in track[2] if b[0] != b"edts"]
        if not keep_groups:
            table[2] = [b for b in table[2] if b[0] not in (b"sgpd", b"sbgp")]
        units = struct.unpack(">I", find(track[2], b"mdia", b"mdhd")[1][16:20])[0]
        if item:
            inner = find([udta], b"udta", b"meta", b"ilst", b"----")
            text = b" 00000000 %08X %08X %016X" % (1024, 0, units - 1024) + b" 00000000" * 8
            inner[1] = inner[1][:-len(text)] + text
            find(boxes, b"moov")[2] = [b for b in find(boxes, b"moov")[2] if b[0] != b"udta"] + [udta]
        name = "movie" + os.path.splitext(source)[1]
        with open(name, "wb") as f:
            f.write(built(boxes))
        s = Sound(name)
        return units, s.report["start_time"], s.report["trim_source"], [onset(x, s.channels) for x in (s.omva, s.apple)]

    if folder:
        for source in ("av.mp4", "av.mov"):
            for edits in (True, False):
                for groups in (True, False):
                    for item in (False, True):
                        note(f"{source}, edit list {edits}, groups {groups}, item {item}", lambda: movie(source, edits, groups, item))
        for source in ("av.mp4", "av.mov", "fragments.mp4", "mono.m4a"):
            note(f"{source} as it is", lambda: Sound(os.path.join(folder, source)).lengths())


def main():
    write_wav("known.wav", signal(), 44100, 2)
    run("afconvert", "-f", "m4af", "-d", "aac", "-b", "128000", "known.wav", "known.m4a")
    run("afconvert", "-f", "mp4f", "-d", "aac", "-b", "128000", "known.wav", "known.mp4")
    encoder()
    statements()
    writers()
    if len(sys.argv) > 2:
        other_encoders(FOLDER)
    notes(FOLDER)
    print(f"{len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    PROGRAMS = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "target", "release"))
    FOLDER = os.path.abspath(sys.argv[2]) if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory() as work:
        READ = os.path.join(work, "read")
        run("xcrun", "swiftc", "-O", os.path.join(HERE, "read.swift"), "-o", READ)
        os.chdir(work)
        code = main()
        os.chdir(HERE)
    sys.exit(code)
