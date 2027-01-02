"""Material whose content is known, and a reader for what the programs write.

Every picture of the movies carries its number, and the length of every pause
and tone follows from how the files are made. So the answers come neither from
OMVA nor from ffmpeg. ffmpeg only encodes the material.
"""
import array
import hashlib
import math
import os
import re
import struct
import subprocess
import zlib
from fractions import Fraction

RATE = 48000
# A tone that rises, so that no two packets are the same, and a high one: a shift
# by one sample is a great difference. T is the time.
SOUND = ("aevalsrc='0.25*sin(2*PI*(440+20*T)*T)+0.2*sin(2*PI*3001*T)"
         "|0.25*sin(2*PI*(554+15*T)*T)+0.2*sin(2*PI*2500*T)':s=48000")
X265 = ["-c:v", "libx265", "-preset", "fast", "-x265-params", "log-level=error:hash=1", "-tag:v", "hvc1"]
AV1 = ["-c:v", "libsvtav1", "-preset", "10", "-crf", "35", "-loglevel", "quiet"]
VP9 = ["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-row-mt", "1", "-b:v", "0", "-crf", "35"]
VP8 = ["-c:v", "libvpx", "-deadline", "realtime", "-cpu-used", "8", "-b:v", "8M"]
MPEG2 = ["-c:v", "mpeg2video", "-b:v", "20M", "-maxrate", "30M", "-bufsize", "9M", "-bf", "2"]
# What cameras for television record: 10 bits, and twice as much colour.
DEEP = ["-c:v", "libx264", "-pix_fmt", "yuv422p10le", "-preset", "veryfast", "-crf", "20"]
INTERLACED = ["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-x264-params", "tff=1"]
X264 = ["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p"]
# A number has this many digits of one block each, in the upper left corner.
DIGITS = 12


def ffmpeg(*arguments, content=None):
    result = subprocess.run(["ffmpeg", "-y", "-v", "error", *arguments], input=content, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"ffmpeg {' '.join(arguments)}: {result.stderr.decode(errors='replace')[:500]}")
    return result.stdout


def read(path):
    with open(path, "rb") as f:
        return f.read()


def write(path, *parts):
    with open(path, "wb") as f:
        f.write(b"".join(parts))
    return path


# ---------- writing ----------

def sound(seconds, start=0):
    """The arguments for the sound from `start` on."""
    return ["-f", "lavfi", "-i", f"{SOUND.replace('T', f'(t+{start})')}:d={float(seconds)}"]


def movie(path, count, first=0, size=(320, 180), rate=30, painted=(), mute=(0, 0), keys=0):
    """`count` pictures with their numbers from `first` on, a key frame every
    `keys` pictures (0: every second), and sound. `painted` covers pictures with a colour: (first, last,
    colour), counted from 0. The sound is silent between the two times of `mute`."""
    width, height = size
    block = 2 * (width // DIGITS // 2)
    strip = b"".join(bytes(255 * (number >> digit & 1) for digit in range(DIGITS)) for number in range(first, first + count))
    graph = (f"[1]scale={block * DIGITS}:{block}:flags=neighbor[strip];[0][strip]overlay=0:0:shortest=1"
             + "".join(f",drawbox=enable='between(n,{a},{b})':color={colour}:t=fill" for a, b, colour in painted))
    silent = f";[2]volume=0:enable='between(t,{mute[0]},{mute[1]})'[a]"
    ffmpeg("-f", "lavfi", "-i", f"testsrc2=size={width}x{height}:rate={rate}",
           "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{DIGITS}x1", "-r", str(rate), "-i", "pipe:0",
           *sound(count / rate, first / rate), "-filter_complex", graph + "[v]" + silent, "-map", "[v]", "-map", "[a]",
           "-c:a", "aac", "-b:a", "192k", *X264, "-g", str(keys or rate), "-bf", "2", path, content=strip)
    return path


def font(path):
    """A TrueType font called Blocks, in which 字 is a square of 0.8 times the size, and a space has
    no outline. It has no other characters."""
    half = lambda *values: struct.pack(f">{len(values)}H", *(value & 0xFFFF for value in values))
    corners = [(100, 0), (100, 800), (900, 800), (900, 0)]
    steps = [[b - a for a, b in zip([0] + line, line)] for line in (list(axis) for axis in zip(*corners))]
    square = half(1, 100, 0, 900, 800, 3, 0) + bytes([1] * 4) + half(*steps[0], *steps[1])
    square += bytes(-len(square) % 4)
    codes, name = [0x20, 0x5B57], lambda number, text: (number, text.encode("utf-16-be"))
    names, texts = [name(1, "Blocks"), name(2, "Regular"), name(4, "Blocks"), name(6, "Blocks")], b""
    records = b""
    for number, text in names:
        records += half(3, 1, 0x409, number, len(text), len(texts))
        texts += text
    segments = [*codes, 0xFFFF]
    characters = half(4, 40, 0, 6, 4, 1, 2, *segments, 0, *segments, *(glyph - code for glyph, code in enumerate(codes, 1)), 1, 0, 0, 0)
    tables = {
        b"OS/2": half(4, 1000, 400, 5, 0, *[0] * 11, *[0] * 5, *[0] * 8, 0, 0, 0x40, 0x20, 0x5B57, 880, -120, 0, 880, 120, *[0] * 4, 0, 0, 0, 0, 0)[:96],
        b"cmap": half(0, 1, 3, 1, 0, 12) + characters,
        b"glyf": square,
        b"head": struct.pack(">IIIIHHQQ4hHHhhh", 0x10000, 0x10000, 0, 0x5F0F3CF5, 0, 1000, 0, 0, 0, 0, 1000, 800, 0, 8, 2, 0, 0),
        b"hhea": struct.pack(">IhhhHhhhhhh4hhH", 0x10000, 880, -120, 0, 1000, 0, 0, 900, 1, 0, 0, 0, 0, 0, 0, 0, 3),
        b"hmtx": half(1000, 100, 500, 0, 1000, 100),
        # The first glyph, for characters without one, looks like the last one.
        b"loca": half(0, 0, 0, len(square) // 2),
        b"maxp": struct.pack(">I14H", 0x10000, 3, 4, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        b"name": half(0, len(names), 6 + 12 * len(names)) + records + texts,
        b"post": struct.pack(">IIhhIIIII", 0x30000, 0, -100, 50, 0, 0, 0, 0, 0),
    }
    at, directory, content = 12 + 16 * len(tables), half(1, 0, len(tables), 128, 3, 16 * len(tables) - 128), b""
    for tag, table in tables.items():
        table += bytes(-len(table) % 4)
        directory += tag + struct.pack(">III", sum(struct.unpack(f">{len(table) // 4}I", table)) & 0xFFFFFFFF, at + len(content), len(table))
        content += table
    return write(path, directory + content)


def squares(path, size):
    """For every picture of a movie of this size, as ffmpeg decodes and shows it: how many white squares lie next to
    each other in its lower half, and the width and height of the first one. The height is that of its middle."""
    width, height = size
    pictures = ffmpeg("-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", f"scale={width}:{height}",
                      "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1")
    found = []
    for start in range(width * height // 2, len(pictures), width * height):
        lines = [pictures[start + y * width:start + (y + 1) * width] for y in range(height // 2)]
        best = (0, 0, 0)
        for line in lines:
            runs = [(run.start(), run.end()) for run in re.finditer(rb"[\xc8-\xff]{4,}", line)]
            if len(runs) > best[0]:
                middle = sum(runs[0]) // 2
                best = (len(runs), runs[0][1] - runs[0][0], sum(other[middle] >= 200 for other in lines))
        found.append(best)
    return found


def size_of(path):
    """The width and the height of a PNG file."""
    return list(struct.unpack_from(">II", read(path), 16))


def number_of(path):
    """The number that a picture in a PNG file carries."""
    data, at, packed = read(path), 8, b""
    width = size_of(path)[0]
    channels = {0: 1, 2: 3, 6: 4}[data[25]] * (data[24] // 8)
    while at < len(data):
        length, kind = struct.unpack_from(">I4s", data, at)
        packed += data[at + 8:at + 8 + length] if kind == b"IDAT" else b""
        at += 12 + length
    block = 2 * (width // DIGITS // 2)
    row = 1 + width * channels
    raw = zlib.decompressobj().decompress(packed, row * (block // 2 + 1))
    before = bytearray(width * channels)
    for start in range(0, len(raw) - row + 1, row):
        line = bytearray(raw[start + 1:start + row])
        for i in range(len(line)):
            left, corner = (line[i - channels], before[i - channels]) if i >= channels else (0, 0)
            up, guess = before[i], 0
            if raw[start] == 1:
                guess = left
            elif raw[start] == 2:
                guess = up
            elif raw[start] == 3:
                guess = (left + up) // 2
            elif raw[start] == 4:
                near = left + up - corner
                guess = min((left, up, corner), key=lambda value: abs(near - value))
            line[i] = (line[i] + guess) & 255
        before = line
    return sum((before[(digit * block + block // 2) * channels] > 127) << digit for digit in range(DIGITS))


def numbers(path, size):
    """The numbers of all pictures of a movie of this size, as ffmpeg decodes them."""
    width, height = size
    block = 2 * (width // DIGITS // 2)
    pictures = ffmpeg("-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1")
    row = block // 2 * width + block // 2
    return [sum((pictures[at + row + digit * block] > 127) << digit for digit in range(DIGITS))
            for at in range(0, len(pictures), width * height)]


def damaged(source, path, number):
    """Change bytes in the middle of a picture."""
    data = bytearray(read(source))
    boxes = Boxes(data)
    trak = next(t for t in boxes.all(boxes.one(boxes.top, b"moov"), b"trak") if boxes.kind(t) == b"vide")
    stbl = boxes.one(boxes.one(boxes.one(trak, b"mdia"), b"minf"), b"stbl")
    _, _, _, at, size = in_tables(boxes, stbl)[number]
    for i in range(at + size // 2, at + size // 2 + 8):
        data[i] ^= 0x55
    return write(path, data)


def wave(path, *channels, rate=RATE):
    """A WAV file with 16 bits. Each channel is a list of numbers from -1 to 1."""
    values, steps = array.array("h", bytes(2 * len(channels) * len(channels[0]))), {}
    for i, channel in enumerate(channels):
        if id(channel) not in steps:
            steps[id(channel)] = array.array("h", [round(value * 32767) for value in channel])
        values[i::len(channels)] = steps[id(channel)]
    data, width = values.tobytes(), 2 * len(channels)
    head = struct.pack("<4sI4s4sIHHIIHH4sI", b"RIFF", 36 + len(data), b"WAVE", b"fmt ", 16, 1, len(channels), rate,
                       rate * width, width, 16, b"data", len(data))
    return write(path, head, data)


def tone(seconds, level, frequency=1000, phase=0.0, rate=RATE, fade=0):
    """A sine whose peaks have `level` decibels, as a list of numbers. It comes
    and goes within `fade` seconds."""
    period = rate // math.gcd(rate, frequency)
    one = [10 ** (level / 20) * math.sin(2 * math.pi * frequency * i / rate + phase) for i in range(period)]
    count = round(seconds * rate)
    values = (one * (count // period + 1))[:count]
    for i in range(round(fade * rate)):
        values[i] *= i / (fade * rate)
        values[-1 - i] *= i / (fade * rate)
    return values


def samples(path):
    """The sound of a WAV file with 16 bits, as one array for each channel."""
    data, at = read(path), 12
    while data[at:at + 4] != b"data":
        if data[at:at + 4] == b"fmt ":
            kind, channels, _, _, _, bits = struct.unpack_from("<HHIIHH", data, at + 8)
            assert (kind in (1, 0xFFFE), bits) == (True, 16), (kind, bits)
        at += 8 + struct.unpack_from("<I", data, at + 4)[0]
    size = min(struct.unpack_from("<I", data, at + 4)[0], len(data) - at - 8)
    values = array.array("h", data[at + 8:at + 8 + size])
    return [values[i::channels] for i in range(channels)]


def with_edits(source, path, edits, kind=b"vide"):
    """Give the track of the kind another edit list: (seconds, start in the media
    in seconds, or None for a pause)."""
    data = read(source)
    boxes = Boxes(data)
    moov = boxes.one(boxes.top, b"moov")
    clock = struct.unpack_from(">I", data, boxes.one(moov, b"mvhd")[0] + 12)[0]
    trak = next(t for t in boxes.all(moov, b"trak") if boxes.kind(t) == kind)
    media = struct.unpack_from(">I", data, boxes.one(boxes.one(trak, b"mdia"), b"mdhd")[0] + 12)[0]
    rows = b"".join(struct.pack(">IiI", round(length * clock), -1 if start is None else round(start * media), 1 << 16)
                    for length, start in edits)
    elst = struct.pack(">I4sII", 16 + len(rows), b"elst", 0, len(edits)) + rows
    edts = struct.pack(">I4s", 8 + len(elst), b"edts") + elst
    begin, end = boxes.one(trak, b"edts")
    assert data.index(b"mdat") < moov[0], "the samples have to lie in front"
    more = len(edts) - (end - begin + 8)
    data = bytearray(data[:begin - 8] + edts + data[end:])
    for box in (moov, trak):
        struct.pack_into(">I", data, box[0] - 8, box[1] - box[0] + 8 + more)
    # The length of the track, and that of the movie.
    struct.pack_into(">I", data, boxes.one(trak, b"tkhd")[0] + 20, round(sum(edit[0] for edit in edits) * clock))
    return write(path, data)


# ---------- reading ----------

class Boxes:
    """The boxes of a movie. A box is (start, end) of its content."""

    def __init__(self, data):
        self.data, self.top = data, (0, len(data))

    def all(self, around, kind):
        at, end = around
        found = []
        while at + 8 <= end:
            size, name = struct.unpack_from(">I4s", self.data, at)
            head = 8
            if size == 1:
                size, head = struct.unpack_from(">Q", self.data, at + 8)[0], 16
            size = size or end - at
            if name == kind:
                found.append((at + head, at + size))
            at += size
        return found

    def one(self, around, kind):
        return self.all(around, kind)[0]

    def kind(self, trak):
        return self.data[self.one(self.one(trak, b"mdia"), b"hdlr")[0] + 8:][:4]

    def table(self, stbl, kind, layout, skip=0):
        """The rows of a table behind version, flags and `skip` bytes."""
        for start, _ in self.all(stbl, kind):
            count = struct.unpack_from(">I", self.data, start + 4 + skip)[0]
            row = struct.Struct(layout)
            return [row.unpack_from(self.data, start + 8 + skip + i * row.size) for i in range(count)]
        return []


def in_tables(boxes, stbl):
    """The packets that the tables of a track name: (time, shift, duration, position, size)."""
    if not boxes.all(stbl, b"stsz"):
        return []
    fixed, count = struct.unpack_from(">II", boxes.data, boxes.one(stbl, b"stsz")[0] + 4)
    sizes = [fixed] * count if fixed else [row[0] for row in boxes.table(stbl, b"stsz", ">I", skip=4)]
    chunks = [row[0] for row in boxes.table(stbl, b"stco", ">I") or boxes.table(stbl, b"co64", ">Q")]
    runs = boxes.table(stbl, b"stsc", ">III") + [(len(chunks) + 1, 0, 0)]
    durations = [duration for number, duration in boxes.table(stbl, b"stts", ">II") for _ in range(number)]
    shifts = [shift for number, shift in boxes.table(stbl, b"ctts", ">Ii") for _ in range(number)] or [0] * count
    packets, time = [], 0
    for (first, each, _), (behind, _, _) in zip(runs, runs[1:]):
        for at in chunks[first - 1:behind - 1]:
            for _ in range(each):
                number = len(packets)
                packets.append((time, shifts[number], durations[number], at, sizes[number]))
                at, time = at + sizes[number], time + durations[number]
    return packets


def in_fragments(boxes, track, defaults):
    """The same for the fragments of a movie. `defaults` are those of `trex`."""
    packets, time = [], 0
    number = lambda at: struct.unpack_from(">I", boxes.data, at)[0]
    for moof in boxes.all(boxes.top, b"moof"):
        for traf in boxes.all(moof, b"traf"):
            at = boxes.one(traf, b"tfhd")[0]
            flags, values = number(at) & 0xFFFFFF, dict(defaults)
            if number(at + 4) != track:
                continue
            assert not flags & 1, "a position that counts from the start of the file"
            at += 8 + (4 if flags & 2 else 0)
            for flag, name in ((8, "duration"), (16, "size")):
                if flags & flag:
                    values[name], at = number(at), at + 4
            for at, _ in boxes.all(traf, b"tfdt"):
                time = struct.unpack_from(">Q", boxes.data, at + 4)[0] if boxes.data[at] else number(at + 4)
            for at, _ in boxes.all(traf, b"trun"):
                flags, count, position = number(at) & 0xFFFFFF, number(at + 4), moof[0] - 8 + number(at + 8)
                assert flags & 1, "a run without a position"
                at += 12 + (4 if flags & 4 else 0)
                for _ in range(count):
                    fields = {"duration": values["duration"], "size": values["size"], "shift": 0}
                    for flag, name in ((0x100, "duration"), (0x200, "size"), (0x400, "flags"), (0x800, "shift")):
                        if flags & flag:
                            fields[name], at = struct.unpack_from(">i" if name == "shift" else ">I", boxes.data, at)[0], at + 4
                    packets.append((time, fields["shift"], fields["duration"], position, fields["size"]))
                    time, position = time + fields["duration"], position + fields["size"]
    return packets


def checksum(packet, is_picture):
    """Stands for a packet. Of a picture in H.264 only the slices count: joining
    may put the parameter sets in front of them once more."""
    if is_picture:
        at, slices = 0, []
        while at < len(packet):
            end = at + 4 + struct.unpack_from(">I", packet, at)[0]
            slices += [packet[at + 4:end]] if 1 <= packet[at + 4] & 31 <= 5 else []
            at = end
        packet = b"".join(slices)
    return hashlib.md5(packet).hexdigest()[:12]


def packets_of_sound(path):
    """The checksums of all packets of the first sound track, in the order of its tables."""
    data = read(path)
    boxes = Boxes(data)
    trak = next(t for t in boxes.all(boxes.one(boxes.top, b"moov"), b"trak") if boxes.kind(t) == b"soun")
    stbl = boxes.one(boxes.one(boxes.one(trak, b"mdia"), b"minf"), b"stbl")
    return [checksum(data[at:at + size], False) for _, _, _, at, size in in_tables(boxes, stbl)]


def played(path):
    """What a movie plays, by the definition of its tables: for each kind of
    track the packets as (from, until, checksum, start within the packet), in
    seconds."""
    data = read(path)
    boxes = Boxes(data)
    moov = boxes.one(boxes.top, b"moov")

    def clock_of(box):
        at = box[0]
        return struct.unpack_from(">I", data, at + (20 if data[at] else 12))[0]

    defaults = {}
    for mvex in boxes.all(moov, b"mvex"):
        for at, _ in boxes.all(mvex, b"trex"):
            track, _, duration, size, _ = struct.unpack_from(">5I", data, at + 4)
            defaults[track] = {"duration": duration, "size": size}
    clock, result = clock_of(boxes.one(moov, b"mvhd")), {}
    for trak in boxes.all(moov, b"trak"):
        mdia, tkhd = boxes.one(trak, b"mdia"), boxes.one(trak, b"tkhd")[0]
        media = clock_of(boxes.one(mdia, b"mdhd"))
        packets = in_tables(boxes, boxes.one(boxes.one(mdia, b"minf"), b"stbl"))
        track = struct.unpack_from(">I", data, tkhd + (20 if data[tkhd] else 12))[0]
        packets += in_fragments(boxes, track, defaults[track]) if track in defaults else []
        kind = boxes.kind(trak).decode()
        shown = sorted((time + shift, duration, data[at:at + size]) for time, shift, duration, at, size in packets)
        if kind == "soun" and all(duration == 1 for _, duration, _ in shown):
            # Uncompressed sound: 1024 samples in a row count as one packet.
            rows = [shown[i:i + 1024] for i in range(0, len(shown), 1024)]
            shown = [(row[0][0], len(row), b"".join(sample for _, _, sample in row)) for row in rows]
        shown = [(at, length, checksum(packet, kind == "vide")) for at, length, packet in shown]
        end = max(at + length for at, length, _ in shown)
        ends = [packet[0] for packet in shown[1:]] + [end]
        edits = [(0, 0, 0)]
        for edts in boxes.all(trak, b"edts"):
            edits = boxes.table(edts, b"elst", ">QqI" if data[boxes.one(edts, b"elst")[0]] == 1 else ">IiI")
        now, found = Fraction(0), []
        for length, begin, _ in edits:
            length, begin = Fraction(length, clock), Fraction(begin, media)
            if begin >= 0:
                stop = begin + length if length else Fraction(end, media)
                for (at, _, packet), until in zip(shown, ends):
                    a, b = max(Fraction(at, media), begin), min(Fraction(until, media), stop)
                    if a < b:
                        found.append((now + a - begin, now + b - begin, packet, a - Fraction(at, media)))
            now += length
        result.setdefault(kind, []).append(found)
    return result
