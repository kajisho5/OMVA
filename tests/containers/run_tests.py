"""The programs on AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU, and on movies whose sound
is MP3 or not compressed. ffmpeg makes the files. What the programs give is compared with
the source, if the coding has no loss, or else with what ffmpeg decodes."""
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
sys.path.insert(0, str(Path(__file__).parent))
import avi  # noqa: E402
import movies  # noqa: E402
from movies import program, run  # noqa: E402

FF = ("ffmpeg", "-v", "error", "-y", "-bitexact")
SECONDS = 2
VIDEO = ("-f", "lavfi", "-i", f"testsrc2=size=160x120:rate=25:duration={SECONDS}")
X264 = ("-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "20", "-preset", "fast")


def sound(rate=48000, channels=2):
    """A different tone in each channel, which a wrong order would exchange."""
    tones = "|".join(f"{0.1 * (c + 1):.1f}*sin({500 + 300 * c}*2*PI*t)" for c in range(channels))
    return ("-f", "lavfi", "-i", f"aevalsrc={tones}:s={rate}:d={SECONDS}")


def heard(path, form="s32le", *options):
    # With several threads, ffmpeg 9.1 decodes the first frame of some FLAC tracks wrongly.
    return run("ffmpeg", "-v", "error", "-threads", "1", "-i", path, "-map", "0:a:0", *options, "-f", form, "-c:a", f"pcm_{form}", "-")


def pictures(path):
    """The checksum of each decoded picture, in the order in which they are shown."""
    listed = run("ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-")
    return [line.split(b",")[-1].strip() for line in listed.splitlines() if not line.startswith(b"#")]


def times(path, field="pts_time"):
    listed = run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", f"packet={field}", "-of", "csv=p=0", path)
    return sorted(float(line.strip(b",")) for line in listed.split())


def check_sound(path, folder, codec, is_exact):
    """All samples of decode, and those of a part that cut makes."""
    wav, part = folder / "a.wav", folder / "part.mp4"
    report = program("decode", path, "--output", wav, "--overwrite")
    if codec not in str(report):
        raise AssertionError((path, codec, report))
    for source, result in ((path, wav), (None, None)):
        if source is None:
            program("cut", path, "--start", "0.513", "--end", "1.207", "--output", part, "--overwrite")
            program("decode", part, "--output", wav, "--overwrite")
            source, result = part, wav
        ours, theirs = heard(result, "s16le"), heard(source, "s16le")
        if is_exact:
            ours, theirs = heard(result), heard(source)
        if is_exact and ours != theirs:
            raise AssertionError((path, source, "samples differ", len(ours), len(theirs)))
        a, b = (struct.unpack(f"<{len(data) // 2}h", data) for data in (ours, theirs))
        if len(a) != len(b) or not a or max(abs(x - y) for x, y in zip(a, b)) > 1:
            raise AssertionError((path, source, "samples differ", len(a), len(b)))


def check_pictures(path, folder, expected):
    """The pictures of copies, when they are shown, and what frame takes out."""
    # AVI counts the pictures in the order in which they are decoded. Some of its packets
    # are empty: then the picture in front of them is shown for longer.
    counted = times(path, "dts_time") if path.suffix == ".avi" else None
    for name in ("copy.mp4", "copy.mkv"):
        copy = folder / name
        program("remux", path, "--output", copy, "--overwrite")
        if pictures(copy) != expected:
            raise AssertionError((path, name, "other pictures", len(pictures(copy)), len(expected)))
        found = times(copy)
        begin = found[0]
        wanted = counted or [begin + number / 25 for number in range(len(expected))]
        if len(found) != len(wanted) or any(abs(a - b) > 0.0011 for a, b in zip(found, wanted)):
            raise AssertionError((path, name, "times", found))
    program("black", path)
    for number in (0, 7, 31):
        time = f"{wanted[number] + 0.02:.4f}"
        taken = folder / "frame.png"
        program("frame", path, "--time", time, "--output", taken, "--overwrite")
        whole = movies.decoded(taken, "rgb24")
        # The colours differ a little, as they are interpolated in another way.
        select = f"select=between(n\\,{max(0, number - 1)}\\,{number + 1})"
        near = movies.decoded(path, "rgb24", "-vf", select)
        errors = [movies.difference(whole, near[at:at + len(whole)]) for at in range(0, len(near), len(whole))]
        if errors.index(min(errors)) != min(number, 1):
            raise AssertionError((path, number, "another picture", errors))


def refused(name, path, code, words, *more):
    r = subprocess.run([ROOT / "target/release" / name, path, *more], capture_output=True, text=True)
    if r.returncode != 1 or f'"code":"{code}"' not in r.stderr or words not in r.stderr:
        raise AssertionError((name, path, r.returncode, r.stderr[:400]))


def shown(path, *options):
    """When each packet is shown, in the order of decoding. A decoder puts pictures into their
    order by itself, which would hide wrong times."""
    entries = ("-show_entries", "packet=pts_time", "-select_streams", "v", "-of", "csv=p=0")
    found = [float(line.decode().strip(",")) for line in run("ffprobe", "-v", "error", *options, *entries, path).split()]
    return [round(time - min(found), 2) for time in found]


def check_order(path, folder):
    """A copy has the pictures of an AVI file in the order in which they are shown, 40 ms apart.
    ffmpeg finds out the same order in its own way."""
    program("remux", path, "--output", folder / "order.mp4", "--overwrite")
    copy, expected = folder / "order.mp4", pictures(path)
    found = times(copy)
    if any(abs(b - a - 0.04) > 0.0011 for a, b in zip(found, found[1:])) or pictures(copy) != expected:
        raise AssertionError((path, "times", found))
    run(*FF, "-fflags", "+genpts", "-i", path, "-map", "0:v", "-c", "copy", folder / "theirs.mp4")
    if shown(copy) != shown(folder / "theirs.mp4") or shown(copy) == sorted(shown(copy)):
        raise AssertionError((path, "the order of the pictures", shown(copy), shown(folder / "theirs.mp4")))


def check_avi(folder, make):
    """What other programs write into AVI files."""
    source = make("parts.avi", *VIDEO, *sound(), "-c:v", "mpeg4", "-bf", "2", "-g", "12", "-c:a", "libmp3lame", "-b:a", "128k")
    streams, packets = avi.read(source.read_bytes())
    (strh, strf), (sound_strh, sound_strf) = streams
    check_order(source, folder)
    # The header of the layer in the first picture alone.
    path = folder / "inside.avi"
    head = strf[40:]
    size = struct.pack("<I", 40)
    first = next(n for n, packet in enumerate(packets) if packet[0] == 0)
    inside = list(packets)
    if b"\0\0\1\x20" not in packets[first][2]:
        inside[first] = (0, packets[first][1], head + packets[first][2], True)
    path.write_bytes(avi.write([[strh, size + strf[4:40]], streams[1]], inside))
    check_order(path, folder)
    if b"\0\0\1\x20" not in (folder / "order.mp4").read_bytes().split(b"esds")[1][:100]:
        raise AssertionError("the decoder's settings are missing")
    path.write_bytes(avi.write([[strh, size + strf[4:40]], streams[1]], [(s, n, c.replace(b"\0\0\1\x20", b"\0\0\1\xb2"), k) for s, n, c, k in packets]))
    refused("probe", path, "invalid_bitstream", "header of their layer")
    # Two pictures in one packet.
    pair = [n for n, packet in enumerate(packets) if packet[0] == 0][1:3]
    packed = [packet for n, packet in enumerate(packets) if n != pair[1]]
    packed[pair[0]] = (*packets[pair[0]][:2], packets[pair[0]][2] + packets[pair[1]][2], False)
    path.write_bytes(avi.write(streams, packed))
    refused("probe", path, "unsupported_format", "several MPEG-4 pictures")

    # Packets that end within a frame, as the file counts bytes.
    for codec, options in (("mp3", ("-c:a", "libmp3lame", "-b:a", "128k")), ("ac3", ("-c:a", "ac3", "-b:a", "192k"))):
        source = make(f"sound-{codec}.avi", *sound(), *options)
        ((strh, strf),), packets = avi.read(source.read_bytes())
        whole = b"".join(packet[2] for packet in packets)
        parts = [(0, b"00wb", whole[at:at + 1000], True) for at in range(0, len(whole), 1000)]
        rate = {"mp3": 16000, "ac3": 24000}[codec]
        path = folder / f"bytes-{codec}.avi"
        path.write_bytes(avi.write([[avi.changed(strh, scale=1, rate=rate, sample_size=1, length=len(whole)), strf]], parts))
        results = []
        for file in (source, path):
            program("decode", file, "--output", folder / "bytes.wav", "--overwrite")
            results.append(heard(folder / "bytes.wav", "s16le"))
        if not results[0] or results[0] != results[1]:
            raise AssertionError((codec, "packets that end within a frame", len(results[0]), len(results[1])))
        # It begins within a frame.
        path.write_bytes(avi.write([[avi.changed(strh, scale=1, rate=rate, sample_size=1, length=len(whole) - 100), strf]], [(0, b"00wb", whole[100:], True)]))
        if "bytes of sound in front of the first frame" not in str(program("remux", path, "--output", folder / "bytes.mp4", "--overwrite")):
            raise AssertionError((codec, "sound that is left out is not named"))

    # A recording that begins within an open group: some of its first pictures refer to one that is gone.
    source = make("group.avi", *VIDEO, *X264, "-g", "12", "-bf", "3", "-x264-params", "open-gop=1:b-pyramid=normal:scenecut=0")
    streams, packets = avi.read(source.read_bytes())
    entries = [n for n, packet in enumerate(packets) if b"\0\0\1\x06\x06" in packet[2]]
    path = folder / "within.avi"
    path.write_bytes(avi.write(streams, packets[entries[0]:]))
    program("remux", path, "--output", folder / "order.mp4", "--overwrite")
    # Of the pictures that are shown, the first one is the thirteenth of the source.
    stated = program("probe", folder / "order.mp4")["streams"][0]
    copied, expected = pictures(folder / "order.mp4"), pictures(source)
    if copied[-20:] != expected[-20:] or abs(float(Fraction(str(stated["duration"]))) - 0.04 * (len(expected) - 12)) > 0.05:
        raise AssertionError(("a recording that begins within a group", stated["duration"], len(copied)))

    # Numbers that only a hostile file states.
    path.write_bytes(avi.write([[avi.changed(streams[0][0], start=0xFFFFFFFF, scale=0xFFFFFFFF), streams[0][1]]], packets))
    refused("probe", path, "unsupported_format", "too long")
    # pic_parameter_set_id 0, seq_parameter_set_id 0, two flags, and 2^31 slice groups less one of type 6.
    bits = "1" + "1" + "00" + "0" * 31 + "1" + "0" * 31 + "00111" + "1" * 64
    bits += "0" * (-len(bits) % 8)
    groups = b"\0\0\1\x68" + int(bits, 2).to_bytes(len(bits) // 8, "big")
    path.write_bytes(avi.write(streams, [(*packets[0][:2], groups + packets[0][2], True), *packets[1:]]))
    refused("probe", path, "invalid_bitstream", "slice groups")


def check_small_frames(folder, make):
    """Frames of MP3 that are so small that the first ones of a part need several in front."""
    # Noise needs the bytes that the tone in front of it has saved.
    tone = "0.1*sin(500*2*PI*t)"
    noise = f"if(lt(mod(t\\,0.5)\\,0.3)\\,{tone}\\,0.3*(random(0)-0.5)+0.3*sin(900*2*PI*t))"
    for name, rate, bits, source in (("a", 16000, "8k", tone), ("b", 16000, "16k", noise), ("c", 32000, "32k", noise)):
        path = make(f"{name}.mp4", "-f", "lavfi", "-i", f"aevalsrc={source}:s={rate}:d=3", "-c:a", "libmp3lame", "-b:a", bits)
        whole, data = heard(path, "s16le"), path.read_bytes()
        frames = []
        for line in run("ffprobe", "-v", "error", "-show_entries", "packet=pts,pos", "-of", "csv=p=0", path).decode().split():
            time, at = map(int, line.strip(",").split(",")[:2])
            # main_data_begin: how many bytes in front of a frame its data begins.
            frames.append((data[at + 4] if rate < 32000 else data[at + 4] << 1 | data[at + 5] >> 7, time))
        inner = [number for number, frame in enumerate(frames[:-2]) if 0.6 * rate < frame[1] < 2.6 * rate]
        farthest = sorted(inner, key=lambda number: -frames[number][0])[:5]
        # The sound of a frame needs up to two in front of it, with their data.
        for at in sorted({frames[number + behind][1] for number in farthest for behind in (0, 1, 2)}):
            program("cut", path, "--start", f"{at / rate:.6f}", "--end", "2.9", "--output", folder / "part.mp4", "--overwrite")
            report = program("decode", folder / "part.mp4", "--output", folder / "part.wav", "--overwrite")
            a, b = (struct.unpack("<3000h", sound[:6000]) for sound in (heard(folder / "part.wav", "s16le"), whole[at * 2:]))
            if max(abs(x - y) for x, y in zip(a, b)) > 1:
                raise AssertionError((name, at, "the sound at the beginning of a part differs", report))
    # Recordings of which the beginning is gone: the first frames lack data of those in front.
    # Behind another sound they take what is left of that one. No file can prevent it, so it is named.
    parts = []
    for name, start in (("first", "0.9"), ("second", "1.35")):
        run(*FF, "-ss", start, "-i", path, "-c", "copy", "-write_xing", "0", folder / f"{name}.mp3")
        parts.append(make(f"{name}.mp4", "-i", folder / f"{name}.mp3", "-c", "copy"))
    program("cut", parts[1], "--start", "0.05", "--end", "0.5", "--output", folder / "late.mp4", "--overwrite")
    parts[1] = folder / "late.mp4"
    silent = program("decode", parts[1], "--output", folder / "part.wav", "--overwrite")["decode"]["silent_frames"]
    lost = program("join", *parts, "--output", folder / "both.mp4", "--overwrite")["not_carried_over"]
    if not silent or len(lost) != 1 or not any(f"input[1]/stream[0]: the silence of {count} frames of MP3" in lost[0] for count in (silent, silent - 1)):
        raise AssertionError(("frames without their data", silent, lost))
    if program("join", path, path, "--output", folder / "both.mp4", "--overwrite")["not_carried_over"]:
        raise AssertionError("no frame of this file lacks data")


def check_chains(folder, make):
    for codec, name in (("flac", "fLaC"), ("libopus", "Opus")):
        first, second = (make(f"{n}-{codec}.ogg", "-f", "lavfi", "-i", f"sine={pitch}:duration=1:sample_rate=48000", "-c:a", codec)
                         for n, pitch in (("a", 440), ("b", 880)))
        chain = folder / f"chain-{codec}.ogg"
        chain.write_bytes(first.read_bytes() + second.read_bytes())
        report = program("probe", chain)
        if len(report["streams"]) != 1 or abs(float(Fraction(str(report["format"]["duration"]))) - 2) > 0.01:
            raise AssertionError((codec, "a chain", report))
        if codec == "flac":
            program("decode", chain, "--output", folder / "chain.wav", "--overwrite")
            if heard(folder / "chain.wav") != heard(first) + heard(second):
                raise AssertionError("the sound of a chain differs")
        program("remux", chain, "--output", folder / "chain.mp4", "--overwrite")
        # Opus needs 80 ms in front, which are four packets (RFC 7845, section 4.6).
        if codec == "libopus" and b"sgpd\1\0\0\0roll\0\0\0\2\0\0\0\1\xff\xfc" not in (folder / "chain.mp4").read_bytes():
            raise AssertionError("Opus without the packets that it needs in front")
    other = make("other.ogg", "-f", "lavfi", "-i", "sine=duration=1:sample_rate=48000", "-ac", "2", "-c:a", "flac")
    chain.write_bytes((folder / "a-flac.ogg").read_bytes() + other.read_bytes())
    refused("probe", chain, "unsupported_format", "different formats")


def check_statements(folder, make):
    """What a file has to state, or is refused."""
    path = make("aac.flv", *VIDEO, *sound(44100), "-c:v", "flv1", "-c:a", "aac")
    program("extract", path, "--output", folder / "aac.m4a", "--overwrite")
    if b"sgpd\1\0\0\0roll\0\0\0\2\0\0\0\1\xff\xff" not in (folder / "aac.m4a").read_bytes():
        raise AssertionError("AAC without the frame that it needs in front")
    path = make("aac.avi", *VIDEO, *sound(44100), "-c:v", "mpeg4", "-c:a", "aac")
    program("extract", path, "--output", folder / "aac.m4a", "--overwrite")
    if b"sgpd\1\0\0\0roll\0\0\0\2\0\0\0\1\xff\xff" not in (folder / "aac.m4a").read_bytes():
        raise AssertionError("AAC of AVI without the frame that it needs in front")
    path = folder / "aac.flv"
    path.write_bytes(path.read_bytes().replace(b"\0\5width", b"\0\5other"))
    refused("probe", path, "unsupported_format", "size of its pictures")
    # H.264 in MXF whose index is gone: a fill item has taken its place.
    # That of ffmpeg has the kinds of the pictures, but not their order.
    path, same = (make(name, *VIDEO, *X264, "-bf", "3") for name in ("h264.mxf", "h264.mp4"))
    data, expected = path.read_bytes(), pictures(path)
    index = bytes.fromhex("060e2b34025301010d01020101100100")
    if index not in data:
        raise AssertionError("no index in this file")
    for content in (data, data.replace(index, bytes.fromhex("060e2b34010101020301021001000000"))):
        path.write_bytes(content)
        program("remux", path, "--output", folder / "index.mp4", "--overwrite")
        found = shown(folder / "index.mp4")
        if pictures(folder / "index.mp4") != expected or found != shown(same) or found == sorted(found):
            raise AssertionError(("H.264 in MXF without an index", content == data, found))


def main():
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)

        def make(name, *options):
            run(*FF, *options, folder / name)
            return folder / name

        # ---- pictures and sound together
        both = {
            "h264.avi": ("h264", "mp3", *X264, "-bf", "0", "-c:a", "libmp3lame"),
            "b.avi": ("h264", "pcm_s16le", *X264, "-bf", "3", "-c:a", "pcm_s16le"),
            "open.avi": ("h264", "pcm_s24le", *X264, "-bf", "3", "-x264-params", "open-gop=1:b-pyramid=normal", "-c:a", "pcm_s24le"),
            "fields.avi": ("h264", "mp3", *X264, "-bf", "2", "-flags", "+ildct+ilme", "-x264-params", "tff=1", "-c:a", "libmp3lame"),
            "jpeg.avi": ("mjpeg", "pcm_u8", "-c:v", "mjpeg", "-pix_fmt", "yuvj420p", "-c:a", "pcm_u8"),
            "h264.flv": ("h264", "aac", *X264, "-c:a", "aac"),
            "mp3.flv": ("h264", "mp3", *X264, "-ar", "44100", "-c:a", "libmp3lame"),
            "ac3.vob": ("mpeg2video", "ac3", "-c:v", "mpeg2video", "-bf", "2", "-c:a", "ac3"),
            "pcm.mxf": ("mpeg2video", "pcm_s24le", "-c:v", "mpeg2video", "-bf", "2", "-c:a", "pcm_s24le"),
            "mp3.mp4": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
            "mp3.mkv": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
            "mp3.ts": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
        }

        def check_both(name):
            picture, coding, *options = both[name]
            path = make(name, *VIDEO, *sound(), *options)
            work = folder / f"{name}-work"
            work.mkdir()
            found = [stream["codec_name"] for stream in program("probe", path)["streams"]]
            if sorted(found) != sorted((picture, coding)):
                raise AssertionError((name, found))
            # Dynamic range and dither of AC-3 are its own (tests/ac3).
            if coding != "ac3":
                check_sound(path, work, coding, coding.startswith("pcm"))
            check_pictures(path, work, pictures(path))

        with ThreadPoolExecutor(4) as pool:
            list(pool.map(check_both, both))
        # This one leaves out three pictures, two of them in a row.
        path = make("held.avi", *VIDEO, "-vf", "select=not(between(n\\,5\\,6)+between(n\\,20\\,20))", "-fps_mode", "passthrough", *X264, "-bf", "2")
        if max(b - a for a, b in zip(times(path, "dts_time"), times(path, "dts_time")[1:])) < 0.1:
            raise AssertionError("no packet of this file is empty")
        check_pictures(path, folder, pictures(path))
        print("[OK] pictures and sound in AVI, FLV, MPEG-PS, MXF, and MP3 in MP4, MKV and TS")

        # ---- sound alone
        for coding in ("s8", "u8", "s16le", "s16be", "s24le", "s24be", "s32le", "s32be", "f32le", "f32be", "f64le", "f64be", "alaw", "mulaw"):
            check_sound(make("a.mov", *sound(44100), "-c:a", f"pcm_{coding}"), folder, coding, coding[0] != "f" and coding != "s32")
        for name, coding in (("a.mkv", "u8"), ("b.mkv", "s16be"), ("c.mkv", "s24le"), ("d.mkv", "f32le"), ("a.aiff", "s16be"), ("b.aiff", "s24be"),
                             ("c.aiff", "f32be"), ("a.caf", "s16le"), ("b.caf", "f64be"), ("a.au", "s16be"), ("b.au", "mulaw"), ("c.au", "alaw"), ("d.aiff", "mulaw"), ("c.caf", "alaw"), ("a.mp4", "s24le")):
            try:
                check_sound(make(name, *sound(), "-c:a", f"pcm_{coding}"), folder, coding, coding[0] != "f")
            except AssertionError as error:
                raise AssertionError((name, coding)) from error
        check_sound(make("six.mov", *sound(channels=6), "-c:a", "pcm_s24le"), folder, "pcm_s24le", True)
        check_sound(make("a.ogg", *sound(), "-c:a", "flac"), folder, "flac", True)
        # Frames so small that the data of one begin several frames in front of it.
        check_sound(make("small.mp4", *sound(24000, 1), "-c:a", "libmp3lame", "-b:a", "8k"), folder, "mp3", False)
        check_sound(make("vbr.mkv", *sound(32000), "-c:a", "libmp3lame", "-q:a", "9"), folder, "mp3", False)
        for name, options in (("opus.ogg", ("-c:a", "libopus")), ("vorbis.ogg", ("-c:a", "libvorbis"))):
            path = make(name, *sound(), *options)
            program("decode", path, "--output", folder / "no.wav", fails="unsupported_codec")
            program("remux", path, "--output", folder / "sound.mkv", "--overwrite")
            if heard(folder / "sound.mkv", "s16le") != heard(path, "s16le"):
                raise AssertionError((name, "the copy sounds different"))
        # Which loudspeaker a channel belongs to is not stated, and is not guessed.
        six = make("six.aiff", "-f", "lavfi", "-i", "aevalsrc=" + "|".join(f"0.{n}*sin({n}00*2*PI*t)" for n in range(1, 7)) + ":d=0.5", "-c:a", "pcm_s24be")
        program("decode", six, "--output", folder / "six.wav")
        wav = (folder / "six.wav").read_bytes()
        at = wav.index(b"fmt ") + 8
        if int.from_bytes(wav[at:at + 2], "little") != 0xFFFE or wav[at + 20:at + 24] != bytes(4):
            raise AssertionError(("the loudspeakers of six channels", wav[at:at + 40].hex()))
        if heard(six) != heard(folder / "six.wav"):
            raise AssertionError("six channels differ")
        print("[OK] uncompressed sound of every depth, and MP3")

        # ---- what begins late, and pauses
        late = make("late.mkv", *VIDEO, "-itsoffset", "0.7", *sound(), *X264, "-c:a", "pcm_s16le")
        report = program("probe", late)["streams"][1]
        if abs(float(Fraction(str(report["start_time"]))) - 0.7) > 0.001:
            raise AssertionError(("late sound", report))
        check_sound(late, folder, "pcm_s16le", True)
        # ---- damage
        whole = (folder / "b.avi").read_bytes()
        cut = folder / "cut.avi"
        cut.write_bytes(whole[:len(whole) // 2])
        r = subprocess.run([ROOT / "target/release/remux", cut, "--output", folder / "cut.mp4"], capture_output=True)
        if r.returncode != 1 or (folder / "cut.mp4").exists():
            raise AssertionError(("a file that is cut off", r.returncode, r.stderr[:300]))
        # Where the sound is over, no frame is left that states which layer it has.
        for codec in ("libmp3lame", "mp2"):
            short = make("short.mp4", "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=2", "-f", "lavfi", "-i", "sine=duration=0.5:sample_rate=48000",
                         "-c:v", "mjpeg", "-c:a", codec)
            program("cut", short, "--start", "1", "--end", "1.5", "--output", folder / "part.mp4", "--overwrite")
        for check in (check_avi, check_small_frames, check_chains, check_statements):
            work = folder / check.__name__
            work.mkdir()

            def make_here(name, *options):
                return make(f"{work.name}/{name}", *options)

            check(work, make_here)
            print(f"[OK] {check.__name__.replace('_', ' ')}")
        print("[OK] late sound, sound that ends early, and a file that is cut off")


if __name__ == "__main__":
    main()
