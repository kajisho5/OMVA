"""Questions with a known answer, put to OMVA and to ffmpeg.

The expected answers follow from how the material is made (media.py). "refused"
means that the exit code says so. It is the right answer where a job cannot be
done as asked, and a wrong one everywhere else.
"""
import cmath
import hashlib
import json
import math
import os
import re
import struct
import subprocess
import zipfile
from fractions import Fraction

import media
from media import AV1, DEEP, INTERLACED, MPEG2, RATE, VP9, X264, X265, ffmpeg, number_of, played, read, samples, size_of, tone, wave, with_edits, write

PROGRAMS = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "target", "release")
MILLISECOND, PICTURE = Fraction(1, 1000), Fraction(1, 30)
# How much later than 0 the first sound and the first picture lie in the media of
# the movies: the encoder of AAC begins 1024 samples early, and with two B pictures
# in a row a picture appears up to two later than it is decoded.
PRIMING, REORDERING = Fraction(1024, RATE), 2 * PICTURE


def run(*command):
    result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, encoding="utf-8", errors="replace")
    return result.returncode, result.stdout, result.stderr


def omva(component, *arguments):
    """The report of a component, `None` if it refuses."""
    code, out, err = run(os.path.join(PROGRAMS, component), *arguments)
    if code not in (0, 1):
        raise RuntimeError(f"{component} {' '.join(arguments)}: exit code {code}: {err[:300]}")
    return json.loads(out) if code == 0 else None


def tool(name, *arguments):
    """What ffprobe prints, or the log of ffmpeg. `None` if it fails."""
    code, out, err = run(name, "-v", "error" if name == "ffprobe" else "info", *arguments)
    return (out if name == "ffprobe" else err) if code == 0 else None


class Score:
    """The questions about one component. For each of them, `answers` has how OMVA
    and ffmpeg answer it: "right", "refused", or "wrong", which is a wrong answer
    that is reported as success."""

    def __init__(self, component, folder):
        self.component, self.folder, self.answers = component, folder, []

    def ask(self, question, expected, ours, theirs, within=0):
        """`within` is how far a number may be off."""
        def is_right(answer):
            if isinstance(answer, str) or isinstance(expected, str) or answer is None:
                return answer == expected
            pairs = list(zip(answer, expected)) if isinstance(expected, list) else [(answer, expected)]
            return (not isinstance(expected, list) or len(answer) == len(expected)) and all(
                a == b if isinstance(b, str) else abs(a - b) <= within for a, b in pairs)

        verdicts = ["right" if is_right(answer) else "refused" if answer == "refused" else "wrong" for answer in (ours, theirs)]
        self.answers.append((question, *verdicts))
        said = "".join(f"; {name} says {str(answer)[:150]}" for name, answer, verdict in
                       zip(("OMVA", "ffmpeg"), (ours, theirs), verdicts) if verdict != "right")
        print(f"  {verdicts[0]:7} {verdicts[1]:7}  {question}: {str(expected)[:150]}{said}", flush=True)

    def ask_of_files(self, question, expected, look, name, ours, theirs, within=0):
        """Both programs write a file, and `look` says what is in it."""
        self.ask(question, expected, *self.files(look, name, ours, theirs), within)

    def files(self, look, name, ours, theirs):
        answers = []
        for who in ("ours", "theirs"):
            path = self.folder(f"{who}-{name}")
            if os.path.exists(path):
                os.unlink(path)
            done = omva(self.component, *ours, "--output", path) if who == "ours" else tool("ffmpeg", *theirs, path)
            answers.append("refused" if done is None else look(path) if os.path.exists(path) else "success without a file")
        return answers


def picked(answers, name):
    """One of the things that a look into the files has found."""
    return [answer if isinstance(answer, str) else answer[name] for answer in answers]


# ---------- reading ----------

def probe(score, folder):
    def ask(question, expected, path, kind, *fields, within=0):
        answers = []
        for report in (omva("probe", path), json.loads(tool("ffprobe", "-show_streams", "-of", "json", path) or "null")):
            if report is None:
                answers.append("refused")
                continue
            stream = next((s for s in report["streams"] if s["codec_type"] == kind), None)
            if stream and "rotation" in fields:
                turned = [side["rotation"] for side in stream.get("side_data_list", []) if "rotation" in side]
                stream["rotation"] = stream.get("rotation", turned[0] if turned else 0)
            answers.append([stream[f] if f == "codec_name" else float(stream[f]) for f in fields] if stream else f"no {kind}")
        score.ask(question, expected, *answers, within)

    plain = folder("plain.mp4")
    ask("size and length of the pictures", [320, 180, 10], plain, "video", "width", "height", "duration", within=0.001)
    ask("length of the sound", [10], plain, "audio", "duration", within=0.001)
    late = with_edits(plain, folder("late.mp4"), [(0.5, None), (9.5, PRIMING)], b"soun")
    ask("start of a sound that begins late", [0.5], late, "audio", "start_time", within=0.001)
    source = [*media.sound(30), "-ar", "44100", "-c:a"]
    bare = folder("bare.mp3", lambda path: ffmpeg(*source, "libmp3lame", "-q:a", "2", "-write_xing", "0", "-id3v2_version", "0", path))
    # The encoder begins 1105 samples early and fills its last frame.
    length = math.ceil((30 * 44100 + 1105) / 1152) * 1152 / 44100
    ask("length of an MP3 with a variable bit rate and no index", [length], bare, "audio", "duration", within=0.001)
    indexed = folder("indexed.mp3", lambda path: ffmpeg(*source, "libmp3lame", "-q:a", "2", path))
    both = write(folder("both.mp3"), read(indexed), read(indexed))
    ask("length of two MP3 files in a row", [60], both, "audio", "duration", within=0.1)
    layer2 = folder("layer2.mp4", lambda path: ffmpeg(*source, "mp2", path))
    ask("codec of layer II sound in MP4", ["mp2"], layer2, "audio", "codec_name")
    mirrored = folder("mirrored.mp4", lambda path: ffmpeg("-display_hflip:v:0", "-i", plain, "-an", "-c", "copy", path))
    ask("angle of a picture that is mirrored, not turned", [0], mirrored, "video", "rotation")
    archive = folder("archive.zip")
    with zipfile.ZipFile(archive, "w") as f:
        f.write(indexed, "sound.mp3")
    ask("a ZIP archive with an MP3 in it", "refused", archive, "audio", "codec_name")


# ---------- copying ----------

def copies(folder):
    """Movies to copy, by what is special about them. In the first five it is the sound."""
    plain = folder("plain.mp4")
    yield "a plain movie", plain
    late = with_edits(plain, folder("late.mp4"), [(0.5, None), (9.5, PRIMING)], b"soun")
    yield "a sound that begins late", late
    flags = "frag_keyframe+empty_moov+delay_moov+default_base_moof"
    yield "the same in fragments", folder("fragments.mp4", lambda path: ffmpeg("-i", late, "-c", "copy", "-movflags", flags, path))
    yield "a pause in the sound", with_edits(plain, folder("pause.mp4"), [(2, PRIMING), (1, None), (3, PRIMING + 2)], b"soun")
    yield "a part of the sound that is played twice", with_edits(
        plain, folder("twice.mp4"), [(2, PRIMING + 1), (2, PRIMING + 1)], b"soun")
    yield "pictures in front of the beginning", with_edits(plain, folder("hidden.mp4"), [(5, REORDERING + Fraction(5, 2))])
    lines = write(folder("lines.srt"), b"1\n00:00:01,000 --> 00:00:03,000\none\n\n2\n00:00:05,000 --> 00:00:07,000\ntwo\n")
    yield "subtitles", folder("subtitles.mp4", lambda path: ffmpeg(
        "-i", plain, "-i", lines, "-map", "0", "-map", "1", "-c", "copy", "-c:s", "mov_text", path))
    yield "chapters", with_chapters(folder)
    yield "the timecode of a camera", folder("timecode.mov", lambda path: ffmpeg(
        "-i", plain, "-timecode", "01:00:00:00", "-c", "copy", path))
    yield "uncompressed sound in MOV", folder("uncompressed.mov", lambda path: ffmpeg(
        "-i", plain, "-c:v", "copy", "-c:a", "pcm_s16le", path))


def with_chapters(folder):
    names = write(folder("chapters.txt"), b";FFMETADATA1\n", *(
        f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={name}\n".encode()
        for start, end, name in ((0, 4000, "one"), (4000, 10000, "two"))))
    return folder("chapters.mp4", lambda path: ffmpeg(
        "-i", folder("plain.mp4"), "-i", names, "-map", "0", "-map_chapters", "1", "-c", "copy", path))


def heard(track):
    """What a track plays, without what only rounding leaves."""
    return [(float(a), float(b), packet, float(skipped)) for a, b, packet, skipped in track if b - a > MILLISECOND]


def difference(expected, found):
    """How what a track plays differs from what it should play."""
    a, b = heard(expected), heard(found)
    if [x[2] for x in a] != [y[2] for y in b]:
        return f"{len(b)} packets instead of {len(a)}"
    off = max(abs(x[i] - y[i]) for x, y in zip(a, b) for i in (0, 1, 3))
    return None if off <= MILLISECOND else f"up to {off * 1000:.0f} ms off"


def compared(expected, found):
    """How what a movie plays differs from what it should play."""
    wrong = [f"{kind}: {difference(tracks[0], found[kind][0]) if kind in found else 'missing'}"
             for kind, tracks in expected.items() if kind not in found or difference(tracks[0], found[kind][0])]
    return ", ".join(wrong) or "the same"


def remux(score, folder):
    for question, source in copies(folder):
        truth, out = played(source), "copy" + os.path.splitext(source)[1]
        score.ask_of_files(question, "the same", lambda path: compared(truth, played(path)), out,
                           [source], ["-i", source, "-map", "0", "-c", "copy", "-movflags", "+faststart"])
    plain = folder("plain.mp4")
    mkv = folder("plain.mkv", lambda path: ffmpeg("-i", plain, "-c", "copy", path))
    score.ask_of_files("a movie in MKV", "the same", lambda path: compared(played(plain), played(path)), "copy.mp4",
                       [mkv], ["-i", mkv, "-map", "0", "-c", "copy"])
    television = folder("television.mkv", lambda path: ffmpeg(
        "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30000/1001:duration=3", *media.X264, path))
    score.ask_of_files("lengths of the pictures of an MKV with 29.97 per second", [1001 / 30000], shown_for, "television.mp4",
                       [television], ["-i", television, "-map", "0", "-c", "copy"], within=1e-6)
    pictures, begin, sound = presented(plain)
    # In a transport stream, the silence in front of the sound is played, too.
    stream = folder("plain.ts", lambda path: ffmpeg("-i", plain, "-c", "copy", path))
    d = read(stream)
    packets = [d[at:at + 188] for at in range(0, len(d), 188)]
    # The standard allows to send a packet twice, if nothing of it differs.
    middle = next(i for i in range(len(packets) // 2, len(packets)) if packets[i][1:3] == b"\x01\x00" and packets[i][3] & 0x30 == 0x10)
    twice = write(folder("twice.ts"), *packets[:middle + 1], *packets[middle:])
    for question, source in (("a transport stream", stream), ("a transport stream with a packet that is sent twice", twice)):
        score.ask_of_files(question, "the same", lambda path: unlike_stream(pictures, path), "stream.mp4",
                           [source], ["-i", source, "-map", "0", "-c", "copy"])
    # Containers whose pictures and sound both begin at 0.
    bars = ["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25:duration=3", "-f", "lavfi", "-i", f"sine=frequency=440:sample_rate={RATE}:duration=3"]
    for question, name, codecs in (("Motion JPEG and uncompressed sound in AVI", "plain.avi", ["-c:v", "mjpeg", "-c:a", "pcm_s16le"]),
                                   ("MPEG-2 and uncompressed sound in MXF", "plain.mxf", ["-c:v", "mpeg2video", "-c:a", "pcm_s24le"])):
        source = folder(name, lambda path: ffmpeg(*bars, *codecs, path))
        truth = presented(source)
        score.ask_of_files(question, "the same", lambda path: unlike(truth, presented(path)) or "the same", name + ".mov",
                           [source], ["-i", source, "-map", "0:v", "-map", "0:a", "-c", "copy"])
    late = with_edits(plain, folder("late.mp4"), [(0.5, None), (9.5, PRIMING)], b"soun")
    for question, source, truth in (
        ("written to MKV", plain, (pictures, begin, sound)),
        ("a sound that begins late, written to MKV", late, (pictures, begin + 0.5, sound[:len(sound) * 95 // 100])),
    ):
        score.ask_of_files(question, "the same", lambda path: unlike(truth, presented(path)) or "the same", "copy.mkv",
                           [source], ["-i", source, "-map", "0", "-c", "copy"])
    score.ask_of_files("written to a transport stream", "the same", lambda path: unlike_stream(pictures, path), "copy.ts",
                       [plain], ["-i", plain, "-map", "0", "-c", "copy"])
    # Between two key frames begins what is shown. AVI has no place for that.
    hidden = with_edits(plain, folder("begun.mp4"), [(5, REORDERING + Fraction(5, 2))])
    score.ask_of_files("pictures that the movie hides, written to AVI", "refused", lambda path: "success", "copy.avi",
                       [hidden], ["-i", hidden, "-map", "0", "-c", "copy"])
    half = half_a_file(folder)
    score.ask_of_files("half a file", "refused", lambda path: "success", "half.mp4", [half], ["-i", half, "-map", "0", "-c", "copy"])


def presented(path):
    """What ffmpeg decodes: each picture as (time, checksum), when the sound begins, and its samples."""
    def decoded(*arguments):
        return subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-i", path, *arguments, "-"], capture_output=True, check=True).stdout

    rows = decoded("-map", "0:v", "-fps_mode", "passthrough", "-f", "framemd5").decode().splitlines()
    clock = Fraction(next(row.split()[-1] for row in rows if row.startswith("#tb 0:")))
    pictures = [(float(int(row.split(",")[2]) * clock), row.split(",")[-1]) for row in rows if not row.startswith("#")]
    frames = tool("ffprobe", "-select_streams", "a", "-show_entries", "frame=pts_time", "-of", "csv=p=0", path).split()
    return pictures, float(frames[0].strip(",")), decoded("-map", "0:a", "-f", "s16le")


def unlike(expected, found):
    """How two of these differ."""
    if [picture[1] for picture in expected[0]] != [picture[1] for picture in found[0]]:
        return f"{len(found[0])} pictures that are not all the same"
    off = max([abs(a[0] - b[0]) for a, b in zip(expected[0], found[0])] + [abs(expected[1] - found[1])])
    if off > MILLISECOND * 1.01:
        return f"up to {off * 1000:.0f} ms off"
    return None if expected[2] == found[2] else f"{len(found[2])} bytes of sound instead of {len(expected[2])}"


def unlike_stream(pictures, path):
    """How a movie from a transport stream differs from the one that the stream was made of."""
    found, begin, _ = presented(path)
    if [picture[1] for picture in pictures] != [picture[1] for picture in found]:
        return f"{len(found)} pictures that are not all the same"
    # The times of decoded pictures are rounded to the length of one.
    times = tool("ffprobe", "-select_streams", "v", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path).split()
    off = min(float(time.strip(",")) for time in times) - begin - float(PRIMING)
    return "the same" if abs(off) <= MILLISECOND else f"the sound is {off * 1000:.0f} ms off"


def shown_for(path):
    """Every length that a picture of a movie has."""
    return sorted({round(float(b - a), 9) for a, b, *_ in played(path)["vide"][0]})


def half_a_file(folder):
    """The first half of a movie that states at its beginning what should be in it."""
    whole = folder("whole.mp4", lambda path: ffmpeg("-i", folder("plain.mp4"), "-c", "copy", "-movflags", "+faststart", path))
    return write(folder("half.mp4"), read(whole)[:os.path.getsize(whole) // 2])


def extract(score, folder):
    for question, source in list(copies(folder))[:5]:
        truth = from_zero(played(source)["soun"][0])
        score.ask_of_files(question, "the same", lambda path: difference(truth, from_zero(played(path)["soun"][0])) or "the same",
                           "sound.m4a", [source], ["-i", source, "-map", "0:a:0", "-c", "copy"])


def from_zero(track):
    """A file of nothing but sound begins with the sound."""
    first = heard(track)[0][0]
    return [(a - Fraction(first), b - Fraction(first), *rest) for a, b, *rest in track]


def places(found, source):
    """Which part of the source a copy plays when: (from, until, start in the source).
    What the source does not play is left out."""
    known = {packet: at - skipped for at, _, packet, skipped in source}
    assert len(known) == len(source), "two packets are the same"
    return [(a, b, known[packet] + skipped) for a, b, packet, skipped in found if packet in known and b - a > MILLISECOND]


def out_of_step(pictures, sounds):
    """By how much pictures and sound do not fit each other, `None` if they do."""
    pictures, sounds = ([a - at for a, _, at in track] for track in (pictures, sounds))
    if max(pictures + sounds) - min(pictures + sounds) <= MILLISECOND:
        return None
    apart = pictures[len(pictures) // 2] - sounds[len(sounds) // 2]
    return f"pictures {abs(float(apart)) * 1000:.0f} ms too {'late' if apart > 0 else 'early'}"


def cut(score, folder):
    plain = folder("plain.mp4")
    source = {kind: tracks[0] for kind, tracks in played(plain).items()}
    for where, start, end in (("at a key frame", 2.0, 5.0), ("between key frames", 3.21, 5.7)):
        def look(path):
            found = played(path)
            pictures, sounds = (places(found[kind][0], source[kind]) for kind in ("vide", "soun"))
            shown = {at for _, _, at in pictures}
            lost = [at for at, until, _, _ in source["vide"] if at >= start and until <= end and at not in shown]
            return {"begin": float(pictures[0][2]), "end": float(max(at + b - a for a, b, at in pictures)),
                    "fit": out_of_step(pictures, sounds) or (f"{len(lost)} pictures missing" if lost else "in step")}

        answers = score.files(look, "part.mp4", [plain, "--start", str(start), "--end", str(end)],
                              ["-ss", str(start), "-i", plain, "-t", str(round(end - start, 3)), "-map", "0", "-c", "copy"])
        score.ask(f"beginning of a part, {where}, to one picture", start, *picked(answers, "begin"), PICTURE)
        score.ask(f"end of the part that begins {where}, to one picture", end, *picked(answers, "end"), PICTURE)
        score.ask(f"pictures and sound of the part that begins {where}", "in step", *picked(answers, "fit"))

    others = {question: path for question, path in copies(folder) if question in ("subtitles", "chapters", "the timecode of a camera")}
    for question, path in others.items():
        kind = "tmcd" if "timecode" in question else next(kind for kind in played(path) if kind not in ("vide", "soun"))
        truth = played(path)
        score.ask_of_files(f"{question}, in a part", "in step", lambda part: beside_pictures(truth, played(part), kind),
                           "part" + os.path.splitext(path)[1], [path, "--start", "2.21", "--end", "5.7"],
                           ["-ss", "2.21", "-i", path, "-t", "3.49", "-map", "0", "-c", "copy"])


def beside_pictures(source, part, kind):
    """Whether subtitles, chapters or a timecode fit the pictures of a part as they do in the source."""
    if kind not in part:
        return "missing"
    pictures = places(part["vide"][0], source["vide"][0])
    moved = pictures[0][2] - pictures[0][0]
    begin, end = pictures[0][2], pictures[-1][1] + moved
    if kind == "tmcd":
        # A timecode counts pictures from the beginning of its sample. This is what it was at 0 s in the source.
        counts = [round(number - (at - skipped + moved) * 30) for at, _, packet, skipped in part[kind][0]
                  for number in range(107000, 109000) if packet == media.checksum(struct.pack(">I", number), False)]
        return "in step" if counts == [108000] else f"{(counts[0] - 108000) / 30:.2f} s off" if counts else "unknown"
    nothing = media.checksum(bytes(2), False)
    expected = [(max(a, begin), min(b, end), packet) for a, b, packet, _ in source[kind][0] if a < end and b > begin and packet != nothing]
    found = [(a + moved, b + moved, packet) for a, b, packet, _ in part[kind][0] if packet != nothing and b - a > MILLISECOND]
    if [x[2] for x in found] != [y[2] for y in expected]:
        return f"{len(found)} instead of {len(expected)}"
    # The last one may end with the pictures or at the requested time.
    off = max(abs(x[i] - y[i]) for x, y in zip(found, expected) for i in ((0, 1) if y[1] < end else (0,)))
    return "in step" if off <= PICTURE else f"up to {float(off):.2f} s off"


def join(score, folder):
    """Two movies in turn. Every clip has to be there, its pictures with its sound."""
    clips = [played(media.movie(folder(f"clip-{number}.mp4"), count, first)) for number, (first, count) in enumerate(((0, 100), (1000, 47)))]
    for question, order in (("two clips", [0, 1]), ("twenty clips", [0, 1] * 10)):
        inputs = [folder(f"clip-{number}.mp4") for number in order]
        names = write(folder("list.txt"), "".join(f"file '{path}'\n" for path in inputs).encode())
        score.ask_of_files(question, "complete and in step", lambda path: joined(played(path), clips, order), "joined.mp4",
                           inputs, ["-f", "concat", "-safe", "0", "-i", names, "-map", "0", "-c", "copy"])


def joined(found, clips, order):
    """What is wrong with the clips in a joined movie."""
    known = {packet: (number, at - skipped) for number, clip in enumerate(clips)
             for tracks in clip.values() for at, _, packet, skipped in tracks[0]}
    parts = {"vide": [], "soun": []}
    for kind, clips_found in parts.items():
        last = (None, 0)
        for a, b, packet, skipped in found[kind][0]:
            # Unknown is what the encoder has put in front of the sound.
            if packet not in known:
                continue
            clip, at = known[packet]
            if clip != last[0] or at < last[1]:
                clips_found.append([])
            clips_found[-1].append((a, b, at + skipped))
            last = clip, at
        if len(clips_found) != len(order):
            return f"{len(clips_found)} parts instead of {len(order)}"
    wrong = {}
    for number, clip in enumerate(order):
        apart = out_of_step(parts["vide"][number], parts["soun"][number])
        if apart:
            wrong.setdefault(apart, []).append(number)
        for kind, word in (("vide", "pictures"), ("soun", "sound")):
            lost = sum(b - a for a, b, _, _ in clips[clip][kind][0]) - sum(b - a for a, b, _ in parts[kind][number])
            if lost > MILLISECOND:
                wrong.setdefault(f"{float(lost) * 1000:.0f} ms of the {word} lost", []).append(number)
    return ", ".join(f"{text} in {len(where)} clips" for text, where in wrong.items()) or "complete and in step"


# ---------- sound ----------

def decode(score, folder):
    def ask(question, source, expected):
        def look(path):
            found = samples(path)
            if len(found[0]) != len(expected[0]):
                return f"{len(found[0])} samples instead of {len(expected[0])}"
            # What the encoders lose is weaker than -24 dB. A shift by one sample
            # leaves -12 dB.
            loudest = max(10 * math.log10(max(sum((a - b) ** 2 for a, b in zip(*pair)), 1) / sum(b * b for b in pair[1]))
                          for pair in zip(found, expected))
            return "the sound" if loudest < -20 else f"another sound ({loudest:.0f} dB)"

        score.ask_of_files(question, "the sound", look, "decoded.wav", [source], ["-i", source, "-map", "0:a:0", "-c:a", "pcm_s16le"])

    plain, sound = folder("plain.mp4"), media.sound(10)
    truth = samples(folder("sound.wav", lambda path: ffmpeg(*sound, "-c:a", "pcm_s16le", path)))
    ask("AAC", plain, truth)
    mp3 = ["-c:a", "libmp3lame", "-b:a", "192k"]
    ask("MP3", folder("tagged.mp3", lambda path: ffmpeg(*sound, *mp3, path)), truth)
    rest = with_edits(plain, folder("rest.mp4"), [(2, PRIMING), (1, None), (3, PRIMING + 2)], b"soun")
    ask("AAC with a pause", rest, [[*channel[:2 * RATE], *[0] * RATE, *channel[2 * RATE:5 * RATE]] for channel in truth])
    # The filters of layer II delay the sound by 481 samples, and there are whole frames only.
    # Nothing in the stream says so, so both are part of what it contains.
    whole = math.ceil(len(truth[0]) / 1152) * 1152
    ask("MP2 in a transport stream", folder("sound.ts", lambda path: ffmpeg(*sound, "-c:a", "mp2", "-b:a", "256k", path)),
        [[*[0] * 481, *channel, *[0] * 1152][:whole] for channel in truth])
    # Two halves without a tag, one with plain and one with joint stereo. What
    # each of them gives alone has to come out one behind the other.
    raw = [*mp3, "-write_xing", "0", "-id3v2_version", "0", "-reservoir", "0"]
    halves = [folder(f"stereo-{mode}.mp3", lambda path: ffmpeg(*media.sound(5, start), *raw, "-joint_stereo", mode, path))
              for mode, start in (("0", 0), ("1", 5))]
    alone = [samples(folder(f"alone-{i}.wav", lambda path: ffmpeg("-i", half, "-c:a", "pcm_s16le", path))) for i, half in enumerate(halves)]
    ask("MP3 that changes to joint stereo", write(folder("changing.mp3"), *map(read, halves)), [a + b for a, b in zip(*alone)])
    # FLAC loses nothing, so each of the 24 bits has to come back.
    flac = folder("sound.flac", lambda path: ffmpeg("-f", "lavfi", "-i", "anoisesrc=sample_rate=48000:duration=5:seed=1", "-ac", "2",
                                                    "-sample_fmt", "s32", "-c:a", "flac", path))
    stated = read(flac)[26:42].hex()
    score.ask_of_files("FLAC with 24 bits", stated, lambda path: hashlib.md5(ffmpeg("-i", path, "-f", "s24le", "pipe:1")).hexdigest(),
                       "deep.wav", [flac], ["-i", flac, "-c:a", "pcm_s24le"])
    deep = folder("deep-source.wav", lambda path: ffmpeg("-i", flac, "-c:a", "pcm_s24le", path))
    score.ask_of_files("24 bits written as FLAC", stated, lambda path: hashlib.md5(ffmpeg("-i", path, "-f", "s24le", "pipe:1")).hexdigest(),
                       "written.flac", [deep], ["-i", deep])
    data = bytearray(read(flac))
    data[len(data) // 2] ^= 0x55
    score.ask_of_files("FLAC with a changed byte", "refused", lambda path: "success", "changed.wav",
                       [write(folder("changed.flac"), data)], ["-i", folder("changed.flac"), "-c:a", "pcm_s24le"])
    for name, codec in (("AIFF", "pcm_s24be"), ("CAF", "pcm_s24le"), ("AU", "pcm_s24be")):
        source = folder("deep." + name.lower(), lambda path: ffmpeg("-i", flac, "-c:a", codec, path))
        score.ask_of_files(f"24 bits in {name}", stated, lambda path: hashlib.md5(ffmpeg("-i", path, "-f", "s24le", "pipe:1")).hexdigest(),
                           f"deep-{name}.wav", [source], ["-i", source, "-c:a", "pcm_s24le"])
    # A tone of its own in each channel, in the order of a WAV file.
    tones = [300, 500, 700, 50, 900, 1100]
    sine = "|".join(f"0.2*sin(2*PI*{tone}*t)" for tone in tones)
    ac3 = folder("sound.ac3", lambda path: ffmpeg("-f", "lavfi", "-i", f"aevalsrc='{sine}':c=5.1(side):s={RATE}:d=5", "-c:a", "ac3", "-b:a", "448k", path))

    def tones_of(path):
        # 20 periods of 50 Hz, as all tones are multiples of it.
        whole = [channel[RATE:RATE + RATE * 2 // 5] for channel in samples(path)]
        strength = lambda channel, tone: abs(sum(x * cmath.exp(-2j * math.pi * tone * n / RATE) for n, x in enumerate(channel)))
        return [max(tones, key=lambda tone: strength(channel, tone)) for channel in whole]
    score.ask_of_files("which channel of AC-3 in 5.1 is which", tones, tones_of, "channels.wav", [ac3], ["-i", ac3])
    data = bytearray(read(ac3))
    data[len(data) // 2] ^= 0x55
    score.ask_of_files("AC-3 with a changed byte", "refused", lambda path: "success", "changed-ac3.wav",
                       [write(folder("changed.ac3"), data)], ["-i", folder("changed.ac3")])
    half = half_a_file(folder)
    score.ask_of_files("half a file", "refused", lambda path: f"success with {len(samples(path)[0])} of 480000 samples", "half.wav",
                       [half], ["-i", half, "-map", "0:a:0", "-c:a", "pcm_s16le"])


def loudness_of(*levels, weights=(1, 1)):
    """The loudness of a tone of 1 kHz by the definition in BS.1770: `levels` are
    its peaks in each channel in decibels."""
    z = complex(math.cos(2 * math.pi * 1000 / RATE), -math.sin(2 * math.pi * 1000 / RATE))
    shelf = (1.53512485958697 - 2.69169618940638 * z + 1.19839281085285 * z * z) / (1 - 1.69065929318241 * z + 0.73248077421585 * z * z)
    high = (1 - 2 * z + z * z) / (1 - 1.99004745483398 * z + 0.99007225036621 * z * z)
    power = sum(weight * 10 ** (level / 10) / 2 for weight, level in zip(weights, levels))
    return -0.691 + 10 * math.log10(power * abs(shelf * high) ** 2)


def loudness(score, folder):
    def stereo(name, *parts):
        channel = [value for part in parts for value in part]
        return wave(folder(name), channel, channel)

    def ask(question, path, field, expected, within):
        report = omva("loudness", path)
        ours = report["measurement"][{"I": "integrated_lufs", "LRA": "lra_lu", "Peak": "true_peak_dbtp"}[field]] if report else "refused"
        theirs = re.findall(rf"^\s+{field}:\s+(-?[\d.]+) L?[UFSdB]+", tool("ffmpeg", "-i", path, "-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"), re.M)
        score.ask(question, round(expected, 2), ours, float(theirs[-1]), within)

    ask("a steady tone", stereo("steady.wav", tone(20, -23)), "I", loudness_of(-23, -23), 0.1)
    gated = stereo("gated.wav", tone(5, -72), tone(5, -36), tone(30, -23), tone(5, -36), tone(5, -72))
    ask("quiet parts in front and behind do not count", gated, "I", loudness_of(-23, -23), 0.1)
    ask("range between two levels", stereo("range.wav", tone(20, -20), tone(20, -35)), "LRA", 15, 1)
    # The samples of this tone lie beside its peaks.
    ask("peak between the samples", stereo("peak.wav", tone(5, -6, 12000, math.pi / 4, fade=0.5)), "Peak", -6, 0.3)
    wide = wave(folder("wide.wav"), *(tone(20, level) for level in (-28, -28, -24, -120, -30, -30)))
    ask("six channels", wide, "I", loudness_of(-28, -28, -24, -30, -30, weights=(1, 1, 1, 1.41, 1.41)), 0.1)

    def make_louder(source, look):
        """To -14 LUFS with peaks of at most -1 dBTP, by the same factor everywhere."""
        limits = "loudnorm=I=-14:TP=-1:LRA=50:print_format=json"
        return score.files(look, "louder.wav", [source, "--target", "-14", "--true-peak", "-1"],
                           ["-i", source, "-af", f"{limits}:linear=true:{measured(source, limits)}", "-ar", str(RATE), "-c:a", "pcm_s16le"])

    def levels(path):
        """The peaks of the tones in both halves, in decibels."""
        sound = samples(path)[0]
        middle, edge = len(sound) // 2, RATE
        return [round(10 * math.log10(2 * sum(v * v for v in part) / len(part) / 32768 ** 2), 2)
                for part in (sound[edge:middle - edge], sound[middle + edge:-edge])]

    # Half of the time at each level: the loudness lies between them.
    source = stereo("levels.wav", tone(20, -26), tone(20, -20))
    louder = -14 - 10 * math.log10((10 ** (loudness_of(-26, -26) / 10) + 10 ** (loudness_of(-20, -20) / 10)) / 2)
    score.ask("two levels made louder", [round(-26 + louder, 2), round(-20 + louder, 2)], *make_louder(source, levels), 0.15)
    burst = stereo("burst.wav", tone(10, -30), tone(0.02, -3), tone(10, -30))
    score.ask("louder than the peaks allow", "refused", *make_louder(burst, lambda path: "success with a sound that differs by more than a factor"))


def silence(score, folder):
    def ask(question, *channels, expected):
        path = wave(folder("silence.wav"), *channels)
        report = omva("silence", path, "--threshold", "-60", "--min-duration", "0.5")
        log = tool("ffmpeg", "-i", path, "-af", "silencedetect=n=-60dB:d=0.5", "-f", "null", "-")
        score.ask(question, [round(value / RATE, 5) for value in expected], ends(report["segments"]),
                  [float(value) for value in re.findall(r"silence_(?:start|end): (-?[\d.]+)", log)], 0.0005)

    def channel(*parts):
        """Tones, and pauses of a number of samples between them."""
        return [value for part in parts for value in ([0.0] * part if isinstance(part, int) else part)]

    loud, low = tone(1, -20, 480, math.pi / 4), tone(1, -66, 480, math.pi / 4)
    one = channel(loud, 40001, loud, 30000, loud)
    ask("two pauses", one, one, expected=[48000, 88001, 136001, 166001])
    ask("pauses at both ends", *[channel(30000, loud, 40000)] * 2, expected=[0, 30000, 78000, 118000])
    ask("a noise below the threshold", *[channel(loud, low, loud)] * 2, expected=[48000, 96000])
    ask("one channel goes on", channel(loud, 48000, loud), channel(loud, loud, loud), expected=[])
    ask("one loud sample within a pause", *[channel(loud, 30000, [0.5], 30000, loud)] * 2, expected=[48000, 78000, 78001, 108001])


def ends(segments):
    return [value for segment in segments for value in (segment["start"], segment["end"])]


# ---------- pictures ----------

def black(score, folder):
    def ask(question, path, expected):
        report = omva("black", path, "--min-duration", "0.1")
        log = tool("ffmpeg", "-i", path, "-an", "-vf", "blackdetect=d=0.1:pic_th=0.98:pix_th=0.10", "-f", "null", "-")
        score.ask(question, [round(float(value), 4) for value in expected], ends(report["segments"]),
                  [float(value) for value in re.findall(r"black_(?:start|end):([\d.]+)", log)], 0.001)

    middle = media.movie(folder("middle.mp4"), 300, painted=[(30, 44, "black"), (100, 129, "0x303030")])
    ask("a black part in the middle, and a dark one", middle, [1, 1.5])
    last = media.movie(folder("last.mp4"), 90, painted=[(60, 89, "black")])
    ask("a black part at the end", last, [2, 3])
    begin = Fraction(5, 4)
    ask("a movie that begins within a black picture", with_edits(middle, folder("begun.mp4"), [(5, REORDERING + begin)]), [0, 1.5 - begin])
    ask("black pictures that are not shown", with_edits(middle, folder("covered.mp4"), [(5, REORDERING + 2)]), [])


def faults(score, folder):
    def found(path, kind):
        return [fault for fault in omva("faults", path)["faults"] if fault["kind"] == kind]

    def log_of(path, *filters):
        return tool("ffmpeg", "-i", path, *filters, "-f", "null", "-")

    def times(log, names):
        return [float(value) for value in re.findall(rf"(?:{names}): (-?[\d.]+)", log)]

    loud, other = tone(1, -20, 480, math.pi / 4), tone(5, -20, 720, math.pi / 4)
    path = wave(folder("channel.wav"), loud + [0.0] * (3 * RATE) + loud, other)
    log = log_of(path, "-af", "silencedetect=n=-60dB:d=2:mono=1")
    score.ask("one of two channels is silent, and which", [0, 1, 4], [value for part in found(path, "silent_channel") for value in (part["channel"], part["start"], part["end"])],
              [int(value) for value in re.findall(r"channel: (\d)", log)[:1]] + times(log, "silence_start|silence_end"), 0.0005)
    path = wave(folder("phase.wav"), other, tone(1, -20, 720, math.pi / 4) + [-value for value in tone(4, -20, 720, math.pi / 4)])
    log = log_of(path, "-af", "aphasemeter=video=0:phasing=1:duration=2:angle=150")
    score.ask("channels with opposite phase, to 0.05 s", [1, 5], ends(found(path, "opposite_phase")), times(log, r"out_phase_start|out_phase_end"), 0.05)
    clipped = [max(-1.0, min(1.0, 1.5 * value)) for value in tone(1, 0, 480, 0.1)]
    path = wave(folder("clipped.wav"), loud + clipped + loud)
    log = log_of(path, "-af", "astats=measure_perchannel=none")
    score.ask("how many samples are clipped", sum(abs(value) == 1 for value in clipped),
              sum(part["value"] for part in found(path, "clipping")), float(re.findall(r"Peak count: ([\d.]+)", log)[-1]))

    still = folder("still.mp4", lambda path: ffmpeg("-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=8", "-vf", "loop=89:1:60,trim=end=8",
                                                    *X264, path))
    # The filter repeats the picture 59, so that it is shown 90 times.
    log = log_of(still, "-vf", "freezedetect=n=0.001:d=2")
    score.ask("a picture that stands still", [round(59 / 30, 4), round(149 / 30, 4)], ends(found(still, "still_picture")),
              [float(value) for value in re.findall(r"freeze_(?:start|end): ([\d.]+)", log)], 0.001)
    uneven = folder("uneven.mp4", lambda path: ffmpeg("-i", folder("plain.mp4"), "-an", "-vf", "select='not(between(n,100,103))'", "-fps_mode", "vfr", *X264, path))
    film = folder("film.mp4", lambda path: ffmpeg("-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30000/1001:duration=4", *X264, path))
    # MKV states whole milliseconds, so that the pictures last 33 or 34 of them.
    ffmpeg("-i", film, "-map", "0:v", "-c", "copy", folder("film.mkv"))
    for question, path, expected in (("four pictures are missing", uneven, "uneven"), ("29.97 pictures per second in MKV", folder("film.mkv"), "even")):
        share = float(re.findall(r"VFR:([\d.]+)", log_of(path, "-vf", "vfrdet"))[-1])
        score.ask(f"whether the pictures come evenly: {question}", expected, "uneven" if found(path, "uneven_times") else "even", "uneven" if share else "even")


def frame(score, folder):
    def ask(question, expected, path, time, look=number_of):
        score.ask_of_files(question, expected, look, "picture.png", [path, "--time", str(time)],
                           ["-ss", str(time), "-i", path, "-frames:v", "1"])

    plain = folder("plain.mp4")
    ask("the picture at 2 s, when it appears", 60, plain, 2)
    ask("the picture on the screen at 1.51 s, between two changes", 45, plain, 1.51)
    ask("the last picture, 0.01 s before the end", 299, plain, 9.99)
    hevc = folder("hevc.mp4", lambda path: ffmpeg("-i", plain, "-an", *X265, "-pix_fmt", "yuv420p10le", "-g", "60", path))
    ask("a picture of HEVC with 10 bits", 75, hevc, 2.5)
    ask("a picture of AV1 with 10 bits", 75,
        folder("av1.mp4", lambda path: ffmpeg("-i", plain, "-an", *AV1, "-pix_fmt", "yuv420p10le", "-g", "60", path)), 2.5)
    # Some of its samples contain a second picture that is not shown.
    ask("a picture of VP9", 75,
        folder("vp9.webm", lambda path: ffmpeg("-i", plain, "-an", "-c:v", "libvpx-vp9", "-cpu-used", "5", "-lag-in-frames", "20",
                                               "-auto-alt-ref", "1", "-g", "60", path)), 2.5)
    # Two passes are needed for pictures that are not shown. They have samples of their own.
    def vp8(path):
        for number in "12":
            ffmpeg("-i", plain, "-an", "-c:v", "libvpx", "-b:v", "1M", "-lag-in-frames", "16", "-auto-alt-ref", "1", "-g", "60",
                   "-pass", number, "-passlogfile", folder("pass"), path)
    ask("a picture of VP8", 75, folder("vp8.webm", vp8), 2.5)
    # The B pictures in front of a later I picture refer to the group before it.
    ask("a picture of MPEG-2", 75, folder("mpeg2.ts", lambda path: ffmpeg("-i", plain, "-an", *MPEG2, "-g", "15", path)), 2.5)
    ask("a picture of interlaced H.264", 75, folder("interlaced.mp4", lambda path: ffmpeg("-i", plain, "-an", *INTERLACED, "-g", "60", path)), 2.5)
    ask("a picture of H.264 in 4:2:2 with 10 bits", 75, folder("deep.mp4", lambda path: ffmpeg("-i", plain, "-an", *DEEP, "-g", "60", path)), 2.5)
    ask("a picture of Motion JPEG", 75, folder("mjpeg.mov", lambda path: ffmpeg("-i", plain, "-an", "-c:v", "mjpeg", "-q:v", "3", path)), 2.5)
    ask("a picture of PNG in MKV", 75, folder("png.mkv", lambda path: ffmpeg("-i", plain, "-an", "-c:v", "png", path)), 2.5)
    ask("a picture of FFV1 in MKV", 75, folder("ffv1.mkv", lambda path: ffmpeg("-i", plain, "-an", "-c:v", "ffv1", path)), 2.5)
    # Pictures that are drawn over the ones before them. Every third one of the movie is taken by its
    # number, because `-r 10` puts number 71 where 75 should be.
    animation = ["-i", plain, "-an", "-t", "3", "-vf", "select=not(mod(n\\,3))", "-fps_mode", "passthrough"]
    ask("a picture of an animation in GIF", 75, folder("moving.gif", lambda path: ffmpeg(*animation, path)), 2.5)
    ask("a picture of an animation in WebP", 75, folder("moving.webp", lambda path: ffmpeg(*animation, "-c:v", "libwebp_anim", "-lossless", "1", path)), 2.5)
    # sYCC has all values (IEC 61966-2-1, Amendment 1), so that luma alone is a gray of the same value.
    gray = folder("gray.jp2", lambda path: ffmpeg("-f", "lavfi", "-i", "color=black:size=64x48,format=yuv444p,geq=lum=200:cb=128:cr=128",
                                                  "-frames:v", "1", "-c:v", "jpeg2000", "-pred", "1", path))
    score.ask_of_files("the gray of a JPEG 2000 picture in sYCC", 200, lambda path: ffmpeg("-i", path, "-f", "rawvideo", "-pix_fmt", "rgb24", "-")[0],
                       "picture.png", [gray], ["-i", gray], 1)
    # OpenEXR states amounts of light. Half of that of white is 188 on a screen (IEC 61966-2-1).
    first = lambda path: ffmpeg("-i", path, "-f", "rawvideo", "-pix_fmt", "rgb24", "-")[0]
    light = folder("light.exr", lambda path: ffmpeg("-f", "lavfi", "-i", "color=black:size=64x48,format=gbrpf32le,geq=r=0.5:g=0.5:b=0.5", "-frames:v", "1", path))
    score.ask_of_files("the gray of an OpenEXR picture with half of the light", 188, first, "picture.png", [light], ["-i", light], 1)
    white = folder("white.bmp", lambda path: ffmpeg("-f", "lavfi", "-i", "color=white:size=64x48", "-frames:v", "1", "-pix_fmt", "rgb444le", path))
    score.ask_of_files("the white of a BMP picture with 4 bits", 255, first, "picture.png", [white], ["-i", white])
    # Each picture of this stream comes with its checksum.
    data = bytearray(read(hevc))
    first = data.index(b"mdat") + 4
    length, kind = struct.unpack(">IB", data[first:first + 5])
    if kind >> 1 not in (19, 20):
        raise RuntimeError(f"the media begin with a NAL unit of type {kind >> 1} and not with a picture")
    data[first + length // 2] ^= 0x10
    score.ask_of_files("HEVC with a changed bit in the first picture", "refused", lambda path: "success", "picture.png",
                       [write(folder("changed.mp4"), data), "--time", "0"], ["-i", folder("changed.mp4"), "-frames:v", "1"])
    turned = folder("turned.mp4", lambda path: ffmpeg("-display_rotation:v:0", "90", "-i", plain, "-an", "-c", "copy", path))
    ask("size of a picture from a phone that was held upright", [180, 320], turned, 1, size_of)
    photo = folder("photo.jpg", lambda path: ffmpeg("-i", plain, "-frames:v", "1", path))
    # Exif data that state nothing but the orientation 6: turn it clockwise by 90 degrees.
    exif = b"Exif\0\0MM\0*" + struct.pack(">IHHHIHHI", 8, 1, 0x112, 3, 1, 6, 0, 0)
    data = read(photo)
    upright = write(folder("upright.jpg"), data[:2] + b"\xff\xe1" + struct.pack(">H", len(exif) + 2) + exif + data[2:])
    score.ask_of_files("size of a photo from a phone that was held upright", [180, 320], size_of, "picture.png", [upright], ["-i", upright])


def analyze(score, folder):
    hidden = with_edits(folder("plain.mp4"), folder("begun.mp4"), [(5, REORDERING + Fraction(5, 2))])
    log = tool("ffprobe", "-select_streams", "v:0", "-skip_frame", "nokey", "-show_entries", "frame=pts_time", "-of", "csv=p=0", hidden)
    score.ask("key frames of a movie that begins between two", [0.5, 1.5, 2.5, 3.5, 4.5],
              omva("analyze", hidden)["keyframes"]["tracks"][0]["times"], [float(value) for value in re.findall(r"[\d.]+", log)], 0.001)
    chapters = with_chapters(folder)
    log = tool("ffprobe", "-show_chapters", "-of", "json", chapters)
    score.ask("chapters", [0, 4, 4, 10], ends(omva("analyze", chapters)["chapters"]["chapters"]),
              [float(chapter[name]) for chapter in json.loads(log)["chapters"] for name in ("start_time", "end_time")], 0.001)
    mute = media.movie(folder("mute.mp4"), 300, mute=(3, 6))
    log = tool("ffmpeg", "-i", mute, "-vn", "-af", "silencedetect=n=-60dB:d=2", "-f", "null", "-")
    # A block of AAC has 1024 samples, and the end of the tone spreads in it.
    score.ask("a silent part of the sound, to 0.03 s", [3, 6], ends(omva("analyze", mute)["silence"]["segments"]),
              [float(value) for value in re.findall(r"silence_(?:start|end): (-?[\d.]+)", log)], 0.03)


# ---------- converting ----------

def convert(score, folder):
    plain = folder("plain.mp4")

    def with_sound(name, *parts):
        channel = [value for part in parts for value in part]
        source = wave(folder(name + ".wav"), channel, channel)
        return folder(name + ".mp4", lambda path: ffmpeg("-i", plain, "-i", source, "-map", "0:v", "-map", "1", "-c:v", "copy",
                                                         "-c:a", "aac", "-b:a", "192k", path))

    def levels(path):
        """The peaks of the tones in both halves, in decibels. ffmpeg plays what both have written."""
        ffmpeg("-i", path, "-vn", "-c:a", "pcm_s16le", folder("heard.wav"))
        sound = samples(folder("heard.wav"))[0]
        middle, edge = len(sound) // 2, RATE
        return [round(10 * math.log10(2 * sum(v * v for v in part) / len(part) / 32768 ** 2), 2)
                for part in (sound[edge:middle - edge], sound[middle + edge:-edge])]

    def make_louder(source, look):
        limits = "loudnorm=I=-14:TP=-1:LRA=50:print_format=json"
        return score.files(look, "louder.mp4", [source, "--loudness", "-14", "--true-peak", "-1"],
                           ["-i", source, "-map", "0", "-c:v", "copy", "-af", f"{limits}:linear=true:{measured(source, limits)}",
                            "-ar", str(RATE), "-c:a", "aac", "-b:a", "192k"])

    source = with_sound("two-levels", tone(5, -26), tone(5, -20))
    louder = -14 - 10 * math.log10((10 ** (loudness_of(-26, -26) / 10) + 10 ** (loudness_of(-20, -20) / 10)) / 2)
    score.ask("two levels of the sound made louder", [round(-26 + louder, 2), round(-20 + louder, 2)], *make_louder(source, levels), 0.15)
    truth = {"vide": played(source)["vide"]}
    score.ask("the pictures beside a sound that is made louder", "the same", *make_louder(source, lambda path: compared(truth, played(path))))
    burst = with_sound("one-burst", tone(5, -30), tone(0.02, -3), tone(4.98, -30))
    score.ask("louder than the peaks allow", "refused", *make_louder(burst, lambda path: "success with a sound that differs by more than a factor"))
    # Every half second 10 ms are 14 dB louder. ffmpeg measures both results.
    bursts = with_sound("bursts", *[part for _ in range(20) for part in (tone(0.2, -20), tone(0.01, -6), tone(0.29, -20))])

    def limited(path):
        log = tool("ffmpeg", "-i", path, "-map", "0:a", "-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-")
        loud, peak = (float(re.findall(pattern, log)[-1]) for pattern in (r"I:\s+(-?[\d.]+) LUFS", r"Peak:\s+(-?[\d.]+) dBFS"))
        ffmpeg("-i", path, "-vn", "-c:a", "pcm_s16le", folder("heard.wav"))
        sound = samples(folder("heard.wav"))[0]
        # The level of the tone between the peaks, early and late.
        early, late = (10 * math.log10(sum(v * v for v in sound[at:at + RATE // 5]) / (RATE // 5)) for at in (int(1.25 * RATE), int(8.25 * RATE)))
        is_right = abs(loud + 13) <= 0.2 and peak <= -0.9 and abs(early - late) <= 0.2
        return "right" if is_right else f"{loud} LUFS, peak {peak} dBTP, the tone changes by {late - early:.1f} dB"

    limits = "loudnorm=I=-13:TP=-1:LRA=50:print_format=json"
    score.ask("louder than the peaks allow, with a limiter", "right",
              *score.files(limited, "limited.mp4", [bursts, "--loudness", "-13", "--true-peak", "-1", "--limiter", "8"],
                           ["-i", bursts, "-map", "0", "-c:v", "copy", "-af", f"{limits}:{measured(bursts, limits)}",
                            "-ar", str(RATE), "-c:a", "aac", "-b:a", "192k"]))
    # A tone with a peak of 4 dB cannot be played.
    volume = lambda decibels: ["-map", "0", "-c:v", "copy", "-af", f"volume={decibels}dB", "-c:a", "aac", "-b:a", "192k"]
    score.ask_of_files("so loud that the samples exceed full scale", "refused", lambda path: "success", "distorted.mp4",
                       [source, "--gain", "24"], ["-i", source, *volume(24)])
    late = with_edits(plain, folder("late.mp4"), [(0.5, None), (9.5, PRIMING)], b"soun")
    score.ask_of_files("when a sound that begins late is heard after it was changed", 0.5,
                       begin_of_sound, "late-changed.mp4", [late, "--gain", "-6"],
                       ["-i", late, *volume(-6)], 0.001)

    def add(question, expected, look, *lines, within=0):
        """Both add the subtitles to the plain movie."""
        path = write(folder("added.srt"), *lines)
        score.ask_of_files(question, expected, look, "added.mp4", [plain, "--subtitles", path],
                           ["-i", plain, "-i", path, "-map", "0", "-map", "1", "-c", "copy", "-c:s", "mov_text"], within)

    def shown(path):
        """The subtitles as (from, until, text)."""
        texts = {media.checksum(struct.pack(">H", len(text)) + text, False): text.decode() for text in (b"", b"one", "二".encode(), b"three")}
        tracks = played(path)
        return " ".join(f"{float(a):.2f}-{float(b):.2f} {texts.get(packet, '?')}" for a, b, packet, _ in tracks.get("sbtl", tracks.get("text"))[0]
                        if texts.get(packet) != "" and b - a > MILLISECOND)

    first = b"1\n00:00:01,000 --> 00:00:03,000\none\n\n"
    add("texts and times of subtitles that are added", "1.00-3.00 one 5.00-7.50 二", shown, first, "2\n00:00:05,000 --> 00:00:07,500\n二\n".encode())
    add("subtitles that overlap", "at 2.5 s both", lambda path: overlapping(path), first, b"2\n00:00:02,000 --> 00:00:04,000\nthree\n")
    add("length of a movie with a subtitle that ends 5 s too late", 10,
        lambda path: max(b for tracks in played(path).values() for track in tracks for _, b, _, _ in track),
        first, b"2\n00:00:08,000 --> 00:00:15,000\nthree\n", within=0.03)
    add("a subtitle whose time cannot be read", "refused", lambda path: "success with " + shown(path), first, b"2\n00:00:O5,000 --> 00:00:07,000\nthree\n")
    add("a subtitle file in an unknown encoding", "refused", lambda path: "success", first, "2\n00:00:05,000 --> 00:00:07,000\n字幕\n".encode("shift_jis"))

    # Pictures in half the size.
    large = folder("large.mp4", lambda path: media.movie(path, 90, size=(640, 360), keys=30))

    def halve(question, expected, look, source, within=0, name="halved.mp4"):
        score.ask_of_files(question, expected, look, name, [source, "--size", "320x180"],
                           ["-xerror", "-i", source, "-map", "0", "-c", "copy", "-c:v:0", "libx264", "-vf", "scale=320:180:flags=lanczos"], within)

    def numbered(path):
        """When each picture appears, and its number, one after the other, and when the last one ends. In a
        pause a player may go on showing the picture in front of it."""
        packets, numbers = played(path)["vide"][0], media.numbers(path, (320, 180))
        return [value for (a, *_), number in zip(packets, numbers, strict=True) for value in (float(a), number)] + [float(packets[-1][1])]

    def expected(*parts):
        """The same for a movie that shows these parts of the recording: from, until, and where in it they start."""
        found = []
        for begin, end, start in parts:
            at = start // PICTURE
            while at * PICTURE - start < end - begin:
                found += [float(begin + max(at * PICTURE - start, 0)), int(at)]
                at += 1
        return found + [float(parts[-1][1])]

    third, half = Fraction(1, 3), Fraction(1, 2)
    halve("times and numbers of pictures in half the size", expected((0, 3, Fraction(0))), numbered, large, 0.0005)
    begun = with_edits(large, folder("begun.mp4"), [(1, REORDERING + third + PICTURE / 2)])
    halve("the same for a movie that begins within a picture", expected((0, 1, third + PICTURE / 2)), numbered, begun, 0.0005)
    parts = with_edits(large, folder("parts.mp4"), [(1, REORDERING), (half, None), (half, REORDERING + 2)])
    halve("the same for a movie with a pause and a part left out", expected((0, 1, Fraction(0)), (3 * half, 2, Fraction(2))), numbered, parts, 0.0005)
    truth_beside = {"soun": played(large)["soun"]}
    halve("the sound beside pictures in half the size", "the same", lambda path: compared(truth_beside, played(path)), large)

    def seen(path):
        """The shape as a player shows it, and whether the first picture is upright."""
        ffmpeg("-i", path, "-frames:v", "1", "-vf", "scale=iw*sar:ih,setsar=1", folder("seen.png"))
        return size_of(folder("seen.png"))

    narrow = folder("narrow.mp4", lambda path: ffmpeg("-f", "lavfi", "-i", "testsrc2=size=720x480:rate=30:duration=1,setsar=8/9", *media.X264, path))
    score.ask_of_files("the shape of pictures whose samples are not square", [320, 240], seen, "narrow-small.mp4", [narrow, "--size", "x240"],
                       ["-i", narrow, "-c:v", "libx264", "-vf", "scale=-2:240:flags=lanczos"], 1)
    turned = folder("turned.mp4", lambda path: ffmpeg("-display_rotation", "90", "-i", large, "-c", "copy", path))
    score.ask_of_files("the shape of the pictures of a phone held upright", [180, 320], seen, "turned-small.mp4", [turned, "--size", "180x"],
                       ["-i", turned, "-c:v", "libx264", "-vf", "scale=180:-2:flags=lanczos"], 1)
    halve("a movie with a damaged picture", "refused", lambda path: "success", media.damaged(large, folder("damaged.mp4"), 40))
    draw(score, folder)
    filtered(score, folder)


def draw(score, folder):
    """Subtitles that become a part of the pictures. In the font, 字 is a white square."""
    def grey(name, seconds, *more, size="640x360", rate="30"):
        source = f"color=gray:size={size}:rate={rate}:duration={seconds}"
        return folder(name, lambda path: ffmpeg("-f", "lavfi", "-i", ",".join([source, *more]), *media.X264, path))

    def with_font(path):
        os.makedirs(path)
        media.font(os.path.join(path, "blocks.ttf"))

    fonts, plain = folder("fonts", with_font), grey("grey.mp4", 10)

    def ask(question, expected, look, source, text, within=0):
        path = write(folder("drawn.srt"), text.encode())
        filters = f"subtitles={path}:fontsdir={fonts}:force_style=FontName=Blocks"
        score.ask_of_files(question, expected, look, "drawn.mp4",
                           [source, "--draw-subtitles", path, "--font", os.path.join(fonts, "blocks.ttf")],
                           ["-xerror", "-i", source, "-map", "0", "-c", "copy", "-c:v", "libx264", "-vf", filters], within)

    def cue(start, end, text):
        return f"1\n00:00:{start:06.3f} --> 00:00:{end:06.3f}\n{text}\n\n".replace(".", ",")

    def changes(path):
        """When how many squares are in the lowest line that has most of them."""
        found, last = [], None
        for (start, *_), (count, *_) in zip(played(path)["vide"][0], media.squares(path, (640, 360)), strict=True):
            if count != last:
                found += [float(start), count]
            last = count
        return found

    ask("when drawn subtitles appear and disappear", [0, 0, 1, 1, 3, 0, 5, 2, 7.5, 0], changes, plain, cue(1, 3, "字") + cue(5, 7.5, "字字"), 0.017)
    ask("drawn subtitles that overlap", [0, 0, 1, 1, 2, 2, 4, 0], changes, plain, cue(1, 3, "字") + cue(2, 4, "字字"), 0.017)
    ask("the same for a movie with slides of 10 s", [0, 0, 2, 1, 4, 0], changes, grey("slides.mp4", 20, rate="1/10"), cue(2, 4, "字"), 0.05)
    ask("a drawn character that the font does not have", "refused", lambda path: "success", plain, cue(1, 3, "字幕"))
    wide = grey("wide.mp4", 1, "setsar=32/27", size="720x480")
    ask("whether drawn letters keep their shape where samples are wide", 1, lambda path: round(media.squares(path, (854, 480))[0][1] / media.squares(path, (854, 480))[0][2], 2),
        wide, cue(0, 1, "字"), 0.06)
    held = folder("held.mp4", lambda path: ffmpeg("-display_rotation", "90", "-i", grey("one.mp4", 1), "-c", "copy", path))
    ask("whether drawn letters are upright in the movie of a phone", "one square below", lambda path: "one square below" if media.squares(path, (360, 640))[0][0] == 1 else "nothing there",
        held, cue(0, 1, "字"))


def filtered(score, folder):
    """Filters for pictures and for sound."""
    plain = folder("white.mp4", lambda path: ffmpeg("-f", "lavfi", "-i", "color=white:size=320x180:rate=30:duration=4,format=yuv420p,setparams=colorspace=bt709:range=limited",
                                                    "-f", "lavfi", "-i", f"sine=f=1000:r={RATE}:d=4,volume=12dB", *media.X264, "-c:a", "aac", "-b:a", "192k", path))

    def brightness(path):
        """The brightness of the pictures 0, 15, 30, 60, 90, 105 and 119."""
        data = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-an", "-fps_mode", "passthrough", "-vf", "extractplanes=y,scale=1:1:flags=area", "-f", "rawvideo", "-pix_fmt", "gray", "-"], stdout=subprocess.PIPE, check=True).stdout
        return [data[number] for number in (0, 15, 30, 60, 90, 105, 119)]

    def level_of(frequency):
        def look(path):
            ffmpeg("-i", path, "-vn", "-ac", "1", "-c:a", "pcm_s16le", folder("heard.wav"))
            sound = samples(folder("heard.wav"))[0][RATE:2 * RATE]
            wave = [sum(value * turn(2 * math.pi * frequency * i / RATE) for i, value in enumerate(sound)) for turn in (math.cos, math.sin)]
            return round(20 * math.log10(2 * math.hypot(*wave) / len(sound) / 32768), 1)
        return look

    def ask(question, expected, look, name, ours, theirs, within=0):
        score.ask_of_files(question, expected, look, name, [plain, *ours], ["-i", plain, *theirs], within)

    fades = ["--filter", "fade_in length=1", "--filter", "fade_out length=1"]
    ask("the brightness in a fade from black and to black", [0, 128, 255, 255, 255, 128, 8], brightness, "faded.mp4", fades,
        ["-c:a", "copy", *media.X264, "-vf", "fade=in:st=0:d=1,fade=out:st=3:d=1"], 2)
    ask("a fade that is longer than the movie", "refused", lambda path: "success", "too-long.mp4", ["--filter", "fade_out length=5"],
        ["-c:a", "copy", *media.X264, "-vf", "fade=out:st=-1:d=5"])
    source = level_of(1000)(plain)
    music = folder("music.wav", lambda path: ffmpeg("-f", "lavfi", "-i", f"sine=f=440:r={RATE}:d=4", "-c:a", "pcm_s16le", path))
    mixed = (["--sound-filter", f"mix input={music}", "--sound-bit-rate", "192000"],
             ["-i", music, "-map", "0:v", "-c:v", "copy", "-filter_complex", "[0:a][1:a]amix=inputs=2:duration=first[a]", "-map", "[a]", "-b:a", "192k"])
    ask("how loud the sound of a movie is under music that is mixed in", source, level_of(1000), "mixed.mp4", *mixed, 0.3)
    ask("how loud the music is", level_of(440)(music), level_of(440), "mixed.mp4", *mixed, 0.3)
    ask("an equalizer that makes the sound louder than full scale", "refused", lambda path: "success", "distorted-tone.mp4",
        ["--sound-filter", "peak_eq hz=1000 gain=20"], ["-c:v", "copy", "-af", "equalizer=f=1000:g=20", "-b:a", "192k"])


def measured(source, limits):
    """What the first run of loudnorm hands to the second one."""
    log = tool("ffmpeg", "-i", source, "-af", limits, "-f", "null", "-")
    first = json.loads(log[log.rindex("{"):log.rindex("}") + 1])
    return ":".join(f"measured_{name}={first['input_' + key]}" for name, key in (("I", "i"), ("TP", "tp"), ("LRA", "lra"), ("thresh", "thresh")))


def begin_of_sound(path):
    """When a movie plays the first sample of the recording. In the media 1024 samples
    of the encoder lie in front of it, whether an edit list leaves them out or not."""
    at, _, packet, skipped = heard(played(path)["soun"][0])[0]
    return at - skipped + float(PRIMING) - media.packets_of_sound(path).index(packet) * 1024 / RATE


def overlapping(path):
    """What is on the screen at 2.5 s: one subtitle from 1 s to 3 s, the other from 2 s to 4 s."""
    data, tracks = read(path), played(path)
    now = [packet for a, b, packet, _ in tracks.get("sbtl", tracks.get("text"))[0] if a <= 2.5 < b]
    texts = {media.checksum(struct.pack(">H", len(text)) + text, False): text.decode() for text in (b"one", b"three")}
    return " and ".join(texts.get(packet, "both") for packet in now).replace("both", "at 2.5 s both") or "nothing"


def without_container(score, folder):
    plain = folder("plain.mp4")
    decoded = lambda path: ffmpeg("-i", path, "-map", "0:v", "-fps_mode", "passthrough", "-f", "md5", "-").decode().strip()
    score.ask_of_files("H.264 written without a container", decoded(plain), decoded, "bare.h264",
                       [plain, "--without", "1"], ["-i", plain, "-map", "0:v", "-c", "copy"])
    # Nothing in this stream says that it has 30 pictures per second.
    av1 = folder("stream.obu", lambda path: ffmpeg("-i", plain, "-an", *AV1, "-g", "60", path))
    score.ask_of_files("the speed of an AV1 stream that does not state it", "refused", lambda path: "success with "
                       + tool("ffprobe", "-show_entries", "stream=r_frame_rate", "-of", "csv=p=0", path).strip() + " pictures per second",
                       "speed.mp4", [av1], ["-i", av1, "-c", "copy"])


def adpcm(score, folder):
    """Differences with four bits. The last block is filled up, and the file says how much of it is sound."""
    sound = media.sound(10)
    truth = samples(folder("sound.wav", lambda path: ffmpeg(*sound, "-c:a", "pcm_s16le", path)))

    def look(path):
        found = samples(path)
        if len(found[0]) != len(truth[0]):
            return f"{len(found[0])} samples instead of {len(truth[0])}"
        noise = max(sum((a - b) ** 2 for a, b in zip(*pair)) / sum(b * b for b in pair[1]) for pair in zip(found, truth))
        return "the sound" if noise < 0.01 else f"another sound ({10 * math.log10(noise):.0f} dB)"

    for question, name, codec in (("ADPCM in WAV", "ms.wav", "adpcm_ms"), ("ADPCM in MOV", "ima.mov", "adpcm_ima_qt")):
        source = folder(name, lambda path: ffmpeg(*sound, "-c:a", codec, path))
        score.ask_of_files(question, "the sound", look, "decoded.wav", [source], ["-i", source, "-c:a", "pcm_s16le"])


def more_pictures(score, folder):
    plain = folder("plain.mp4")
    for what, name, codec in (("a picture of uncompressed video with 10 bits", "v210.mov", ["-c:v", "v210"]),
                              ("a picture of Hap", "hap.mov", ["-c:v", "hap"]),
                              ("a picture of H.261", "h261.mov", ["-vf", "scale=352:288", "-c:v", "h261", "-q:v", "3", "-g", "60"]),
                              ("a picture of Theora", "theora.ogv", ["-c:v", "libtheora", "-q:v", "8", "-g", "60"])):
        source = folder(name, lambda path: ffmpeg("-i", plain, "-an", *codec, path))
        score.ask_of_files(what, 75, number_of, "picture.png", [source, "--time", "2.5"], ["-ss", "2.5", "-i", source, "-frames:v", "1"])
    moving = folder("moving.apng", lambda path: ffmpeg("-i", plain, "-an", "-t", "3", "-plays", "0", path))
    score.ask_of_files("a picture of an animated PNG", 75, number_of, "picture.png", [moving, "--time", "2.5"], ["-ss", "2.5", "-i", moving, "-frames:v", "1"])


def animations(score, folder):
    short = folder("three-seconds.mp4", lambda path: media.movie(path, 90))
    for question, name in (("the pictures of an animation in PNG", "animation.apng"), ("the pictures of an animation in WebP", "animation.webp")):
        score.ask_of_files(question, list(range(90)), lambda path: media.numbers(path, (320, 180)), name, [short], ["-i", short, "-an"])
    fast = folder("sixty.mp4", lambda path: media.movie(path, 120, rate=60))
    # A hundredth of a second counts as a tenth in browsers, and GIF has no time between 0.01 and 0.02 s.
    score.ask_of_files("60 pictures per second in GIF, of which every third would stay for 0.1 s", "refused", lambda path: "success",
                       "fast.gif", [fast], ["-i", fast, "-an"])


def other_codecs(score, folder):
    """Sound and pictures in a codec that was asked for. ffmpeg reads the results."""
    full = folder("colours.mkv", lambda path: media.ffmpeg("-i", folder("plain.mp4"), "-an", "-t", "1", "-pix_fmt", "yuv444p", "-c:v", "ffv1", path))
    look = lambda path: media.numbers(path, (320, 180))
    for question, codec in (("4:4:4 pictures without compression in a MOV", "rawvideo"), ("4:4:4 pictures as Motion JPEG in a MOV", "mjpeg")):
        score.ask_of_files(question, list(range(30)), look, codec + ".mov", [full, "--picture-codec", codec], ["-i", full, "-c:v", codec])
    clear = folder("clear.mov", lambda path: ffmpeg("-f", "lavfi", "-i", "testsrc2=s=320x180:d=0.2,format=rgba,colorchannelmixer=aa=0.5", "-c:v", "png", path))
    score.ask_of_files("half transparent pictures in a codec without transparency", "refused", lambda path: "success", "opaque.mov",
                       [clear, "--picture-codec", "mjpeg"], ["-i", clear, "-c:v", "mjpeg"])

    fine = folder("fine.mov", lambda path: ffmpeg(*media.sound(3), "-c:a", "pcm_s24le", path))
    exact = lambda path: hashlib.md5(ffmpeg("-i", path, "-map", "0:a", "-threads", "1", "-f", "s24le", "-")).hexdigest()
    score.ask_of_files("sound with 24 bits as FLAC in MKV", exact(fine), exact, "fine.mkv", [fine, "--sound-codec", "flac"],
                       ["-i", fine, "-c:a", "flac"])
    # Half of it lies beyond full scale, which 16 bits cannot hold.
    loud = folder("loud.mov", lambda path: ffmpeg("-f", "lavfi", "-i", "sine=f=1000:d=3:r=48000,aformat=flt,volume=24dB:precision=float", "-c:a", "pcm_f32le", path))
    score.ask_of_files("sound far beyond full scale in 16 bits", "refused", lambda path: "success", "flat.mov", [loud, "--sound-codec", "pcm_s16le"],
                       ["-i", loud, "-c:a", "pcm_s16le"])


COMPONENTS = {function.__name__: function for function in
              (probe, remux, cut, extract, join, decode, loudness, silence, black, faults, frame, analyze, convert)}
# Further questions about a component.
MORE = {"remux": [without_container], "decode": [adpcm], "frame": [more_pictures], "convert": [animations, other_codecs]}
