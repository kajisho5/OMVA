"""Formats that are read through `movie.rs`, and some that are written: streams without a
container, animations, pictures without compression, Hap, H.261, Theora and ADPCM. What the
programs do is compared with what ffmpeg reads from the same files."""
import json
from pathlib import Path
import struct
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import movies  # noqa: E402
from movies import decoded, difference, program, run  # noqa: E402

RATE = "30000/1001"
VIDEO = ["-f", "lavfi", "-i", f"testsrc2=size=128x96:rate={RATE}:duration=1.2"]
SOUND = ["-f", "lavfi", "-i", "aevalsrc=0.4*sin(2*PI*440*t)|0.3*sin(2*PI*1250*t):s=48000:d=1.2"]
X265 = ["-c:v", "libx265", "-x265-params", "log-level=none:keyint=12:pools=1", "-tag:v", "hvc1"]
# What is written as a stream of its own: the source, its container, and whether the stream
# states how fast its pictures follow each other.
STREAMS = {
    "h264": (VIDEO + ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "12", "-bf", "2"], "mp4", False),
    "h265": (VIDEO + X265 + ["-pix_fmt", "yuv420p"], "mp4", False),
    "m2v": (VIDEO + ["-c:v", "mpeg2video", "-q:v", "3", "-bf", "2"], "mkv", True),
    "m1v": (VIDEO + ["-c:v", "mpeg1video", "-q:v", "3", "-bf", "2"], "mkv", True),
    "obu": (VIDEO + ["-c:v", "libsvtav1", "-preset", "10", "-g", "12"], "mp4", False),
    "av1.ivf": (VIDEO + ["-c:v", "libsvtav1", "-preset", "10", "-g", "12"], "webm", True),
    "vp9.ivf": (VIDEO + ["-c:v", "libvpx-vp9", "-g", "12", "-deadline", "realtime"], "webm", True),
    "vp8.ivf": (VIDEO + ["-c:v", "libvpx", "-g", "12", "-deadline", "realtime"], "webm", True),
    "ac3": (SOUND + ["-c:a", "ac3"], "mp4", True),
    "eac3": (SOUND + ["-c:a", "eac3"], "mp4", True),
    "aac": (SOUND + ["-c:a", "aac"], "mp4", True),
    "mp3": (SOUND + ["-c:a", "libmp3lame"], "mp4", True),
}


def make(path, *args):
    run("ffmpeg", "-v", "error", "-y", *args, path)
    return path


def frames(path):
    """The checksum of each picture or piece of sound, without what an edit list hides."""
    edits = ["-ignore_editlist", "1"] if path.suffix == ".mp4" else []
    out = run("ffmpeg", "-v", "error", "-flags2", "+skip_manual", *edits, "-i", path, "-map", "0:0", "-fps_mode", "passthrough", "-f", "framemd5", "-")
    found = [line.split(",")[-1].strip() for line in out.decode().splitlines() if not line.startswith("#")]
    assert found, path
    return found


def times(path):
    """When the packets are shown, in the order of the file, from the first moment on."""
    out = run("ffprobe", "-v", "error", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path).decode().split()
    found = [float(value.strip(",")) for value in out]
    return [round(value - min(found), 3) for value in found]


def check_streams(d):
    for name, (args, container, states_rate) in STREAMS.items():
        source, out = make(d / f"source.{container}", *args), d / f"bare.{name}"
        report = program("remux", source, "--output", out, "--overwrite")
        assert frames(out) == frames(source), (name, "what ffmpeg reads")
        assert states_rate or any("per second" in text for text in report["not_carried_over"]), (name, report)
        if name.endswith(("m1v", "m2v", "ivf")):
            program("remux", out, "--input-rate", "25", "--output", d / "back.mp4", "--overwrite", fails="invalid_request")
        for back in ("back.mp4", "back.mkv"):
            # ffmpeg writes no time for a packet of MPEG video in MP4 that it cannot tell.
            back, rate = d / back, [] if states_rate else ["--input-rate", RATE]
            if rate:
                error = program("remux", out, "--output", back, "--overwrite", fails="missing_frame_rate")["error"]
                # The clock of x264 and x265 suggests it, which is no promise.
                assert name == "obu" or error["details"] == {"likely_rate": RATE}, (name, error)
            program("remux", out, *rate, "--output", back, "--overwrite")
            assert frames(back) == frames(source), (name, back.name)
            near = [abs(a - b) for a, b in zip(times(back), times(source), strict=True)]
            assert max(near) < 0.0021, (name, back.name, max(near))
        print("[OK] streams:", name)
    both = make(d / "both.mp4", *VIDEO, *SOUND, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest")
    program("remux", both, "--output", d / "both.h264", fails="unsupported_codec")
    # H.266 is read, but nobody could open a movie with it.
    make(d / "only.266", *VIDEO, "-frames:v", "8", "-pix_fmt", "yuv420p10le", "-c:v", "libvvenc", "-preset", "faster")
    assert program("probe", d / "only.266")["streams"][0]["codec_name"] == "vvc"
    for name in ("vvc.mp4", "vvc.mkv"):
        program("remux", d / "only.266", "--output", d / name, fails="unsupported_codec")
    assert not (d / "both.h264").exists()
    program("remux", both, "--input-rate", "25", "--output", d / "rate.mp4", fails="invalid_request")


def animation_times(path):
    """The durations in the file, in hundredths of a second."""
    data, at = path.read_bytes(), 0
    if path.suffix == ".gif":
        found = [i for i in range(len(data) - 7) if data[i:i + 3] == b"\x21\xf9\x04" and data[i + 7] == 0]
        return [struct.unpack_from("<H", data, i + 4)[0] for i in found]
    found = []
    at = 8 if path.suffix == ".apng" else 12
    while at < len(data):
        if path.suffix == ".apng":
            size, kind = struct.unpack_from(">I4s", data, at)
            if kind == b"fcTL":
                up, down = struct.unpack_from(">HH", data, at + 8 + 20)
                found.append(100 * up / (down or 100))
            at += size + 12
        else:
            kind, size = struct.unpack_from("<4sI", data, at)
            if kind == b"ANMF":
                found.append(int.from_bytes(data[at + 8 + 12:at + 8 + 15], "little") / 10)
            at += 8 + size + size % 2
    return found


def check_animations(d):
    """A movie with 25 pictures per second, whose durations all three formats can state."""
    source = make(d / "short.mp4", "-f", "lavfi", "-i", "gradients=size=96x64:rate=25:duration=0.6:n=6:seed=7", "-c:v", "libx264", "-qp", "0", "-pix_fmt", "yuv420p")
    n, pictures = 96 * 64 * 3, {}
    for name in ("moving.apng", "moving.webp", "moving.gif"):
        out = d / name
        report = program("convert", source, "--plays", "3", "--output", out, "--overwrite")
        assert report["verified"], report
        assert report["animation"]["is_lossless"] == (not name.endswith("gif")), report
        pictures[name] = decoded(out, "rgb24", *(["-t", "0.6"] if name.endswith("gif") else []))[:15 * n]
        assert animation_times(out) == [4] * 15 and len(pictures[name]) == 15 * n, (name, animation_times(out), len(pictures[name]) / n)
    assert pictures["moving.apng"] == pictures["moving.webp"], "the formats without loss"
    for k in (0, 7, 14):
        program("frame", source, "--time", f"{(k + 0.5) / 25}", "--output", d / "frame.png", "--overwrite")
        assert decoded(d / "frame.png", "rgb24") == pictures["moving.apng"][k * n:k * n + n], (k, "the picture of frame")
    # 256 colours for each picture: an error of 40 dB.
    error = difference(pictures["moving.gif"], pictures["moving.apng"])
    assert error < 6.5, error
    plays = {"moving.apng": (b"acTL", 8, ">I", 3), "moving.webp": (b"ANIM", 12, "<H", 3), "moving.gif": (b"NETSCAPE2.0", 13, "<H", 2)}
    for name, (mark, behind, kind, wanted) in plays.items():
        data = (d / name).read_bytes()
        assert struct.unpack_from(kind, data, data.index(mark) + behind)[0] == wanted, name
    # A picture of a hundredth of a second is one that programs do not show as such.
    fast = make(d / "fast.mp4", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=120:duration=0.1", "-c:v", "libx264", "-pix_fmt", "yuv420p")
    program("convert", fast, "--output", d / "fast.gif", fails="unsupported_format")
    print("[OK] animations written: %.1f mean square error of GIF" % error)


def check_apng(d):
    for name, fmt in (("plain", "rgb24"), ("clear", "rgba"), ("gray", "gray"), ("table", "pal8")):
        graph = "testsrc2=size=64x48:rate=10:duration=0.5" + (",format=rgba,colorchannelmixer=aa=0.6" if name == "clear" else "")
        path = make(d / f"{name}.png", "-f", "lavfi", "-i", graph, "-pix_fmt", fmt, "-plays", "0", "-f", "apng")
        movies.check_pixels(path, "apng", d, (64, 48), [k / 10 for k in range(6)])
        movies.check_no_copy(path, d)
    print("[OK] APNG read")


def check_plain_pictures(d):
    """R, G and B reach the picture as they are. Those of luma and colour go through the
    formulas of frame, and lose nothing in front of them."""
    w, h = movies.SIZE
    rgb = {"avi": ("bgr24",), "mov": ("rgb24", "rgba", "argb")}
    for container, formats in rgb.items():
        for fmt in formats:
            path = make(d / f"{fmt}.{container}", "-f", "lavfi", "-i", "testsrc=size=62x46:rate=10:duration=0.3", "-c:v", "rawvideo", "-pix_fmt", fmt)
            movies_picture(path, "rawvideo", d, (62, 46), 10)
    source = ["-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate={movies.RATE}:duration=0.6"]
    for name, codec, args in (
        ("yuyv.avi", "rawvideo", ["-c:v", "rawvideo", "-pix_fmt", "yuyv422"]), ("i420.avi", "rawvideo", ["-c:v", "rawvideo", "-pix_fmt", "yuv420p"]),
        ("uyvy.mov", "rawvideo", ["-c:v", "rawvideo", "-pix_fmt", "uyvy422"]), ("uyvy.mkv", "rawvideo", ["-c:v", "rawvideo", "-pix_fmt", "uyvy422"]),
        ("v210.mov", "v210", ["-c:v", "v210"]), ("v210.avi", "v210", ["-c:v", "v210"]), ("v308.mov", "v308", ["-c:v", "rawvideo", "-pix_fmt", "vyu444"]),
        ("420.y4m", "rawvideo", ["-pix_fmt", "yuv420p"]), ("422.y4m", "rawvideo", ["-pix_fmt", "yuv422p"]), ("444.y4m", "rawvideo", ["-pix_fmt", "yuv444p"]),
        ("422p10.y4m", "rawvideo", ["-pix_fmt", "yuv422p10le", "-strict", "-1"]),
    ):
        path = make(d / name, *source, *args)
        check_samples(path, codec, d)
    print("[OK] pictures without compression")


def planar(path):
    """The pictures in planes, as ffmpeg gives them, and their format."""
    found = movies.decoded_format(path)
    fmt = {"yuyv422": "yuv422p", "uyvy422": "yuv422p", "vyu444": "yuv444p"}.get(found, found)
    return decoded(path, fmt), fmt


def check_samples(path, codec, d):
    """A picture of frame is made from exactly the samples that the file has."""
    (w, h), (data, fmt) = movies.SIZE, planar(path)
    depth = 10 if fmt.endswith("10le") else 8
    across, down = {"420": (2, 2), "422": (2, 1), "444": (1, 1)}[fmt[3:6]]
    wide, size = depth // 10 + 1, w * h + 2 * (w // across) * (h // down)
    a, b, c, e = movies.BT601
    for number in (0, 13):
        report = program("frame", path, "--time", f"{(number + 0.5) / movies.RATE:.6f}", "--output", d / "frame.png", "--overwrite")["frame"]
        assert report["codec_name"] == codec, (path, report)
        part = data[number * size * wide:(number + 1) * size * wide]
        values = [int.from_bytes(part[i:i + wide], "little") for i in range(0, len(part), wide)]
        if depth == 10:
            values = [min(255, (value + 2) >> 2) for value in values]
        second, third = values[w * h:(w * h + size) // 2], values[(w * h + size) // 2:]
        expected = bytearray()
        for y in range(h):
            for x in range(w):
                at = y // down * (w // across) + x // across
                luma, u, v = 298 * (values[y * w + x] - 16) + 128, second[at] - 128, third[at] - 128
                expected += bytes(min(255, max(0, s >> 8)) for s in (luma + a * v, luma - b * u - c * v, luma + e * u))
        assert decoded(d / "frame.png", "rgb24") == expected, (path, number)
    assert program("black", path)["summary"]["segment_count"] == 0, path
    program("convert", path, "--qp", "8", "--output", d / "changed.mp4", "--overwrite")
    error = difference(decoded(d / "changed.mp4", "gray"), decoded(path, "gray"))
    assert error < 3, (path, error)


def movies_picture(path, codec, d, size, rate):
    """Pictures of R, G and B, which frame keeps without loss."""
    n, pictures = size[0] * size[1] * 3, decoded(path, "rgb24")
    for number in range(len(pictures) // n):
        report = program("frame", path, "--time", f"{(number + 0.5) / rate}", "--output", d / "frame.png", "--overwrite")["frame"]
        assert (report["codec_name"], report["width"], report["height"]) == (codec, *size), (path, report)
        assert decoded(d / "frame.png", "rgb24") == pictures[number * n:number * n + n], (path, number)


def check_hap(d):
    for kind in ("hap", "hap_q"):
        for container in ("mov", "avi"):
            path = make(d / f"{kind}.{container}", "-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=0.2", "-c:v", "hap", "-format", kind)
            movies_picture(path, "hap", d, (64, 48), 10)
    path = make(d / "clear.mov", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=10:duration=0.2,format=rgba,colorchannelmixer=aa=0.5", "-c:v", "hap", "-format", "hap_alpha")
    movies.check_transparent(path, d)
    print("[OK] Hap")


def check_h261(d):
    """The standard leaves the last bit of the transform to the decoder."""
    source = ["-f", "lavfi", "-i", f"testsrc2=size=176x144:rate={RATE}:duration=0.5", "-c:v", "h261", "-q:v", "4"]
    for name in ("one.h261", "one.avi", "one.mov", "one.mkv"):
        path = make(d / name, *source)
        stream = program("probe", path)["streams"][0]
        assert (stream["codec_name"], stream["width"], stream["height"]) == ("h261", 176, 144), stream
        out = d / "changed.mp4"
        program("convert", path, "--qp", "6", "--output", out, "--overwrite")
        found, wanted = decoded(out, "yuv420p"), decoded(path, "yuv420p")
        assert len(found) == len(wanted) and difference(found, wanted) < 2, (name, len(found), len(wanted), difference(found, wanted))
    assert times(d / "changed.mp4") is not None
    print("[OK] H.261")


def check_theora(d):
    w, h = movies.SIZE
    source = ["-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate={movies.RATE}:duration=1", "-c:v", "libtheora", "-q:v", "8", "-g", "12"]
    for name in ("one.ogv", "one.mkv"):
        for fmt in ("yuv420p", "yuv422p", "yuv444p"):
            path = make(d / name, *source, "-pix_fmt", fmt)
            check_samples(path, "theora", d)
    path = d / "one.ogv"
    copy = d / "copy.mkv"
    program("remux", make(path, *source, "-pix_fmt", "yuv420p"), "--output", copy, "--overwrite")
    assert frames(copy) == frames(path)
    # A rate and a position whose product needs more than 64 bits, and the greatest position.
    data = path.read_bytes()
    last = data.rindex(b"OggS")
    for behind, patch in ((26, struct.pack(">I", 2 ** 32 - 1)), (7, bytes([3, 2, 0]))):
        header = data.index(b"\x80theora") + behind
        broken = bytearray(data)
        broken[header:header + len(patch)] = patch
        broken[last + 6:last + 14] = struct.pack("<q", 2 ** 63 - 1 if behind == 7 else 2 ** 40)
        for page in (0, last):
            broken[page:] = with_checksum(broken[page:])
        (d / "broken.ogv").write_bytes(broken)
        program("probe", d / "broken.ogv", fails="invalid_bitstream")
    print("[OK] Theora")


def with_checksum(data):
    """`data` with the checksum of the Ogg page that it begins with (RFC 3533, section 6)."""
    size = 27 + data[26] + sum(data[27:27 + data[26]])
    data[22:26] = bytes(4)
    value = 0
    for byte in data[:size]:
        value ^= byte << 24
        for _ in range(8):
            value = (value << 1 ^ (0x04C11DB7 if value >> 31 else 0)) & 0xFFFFFFFF
    data[22:26] = value.to_bytes(4, "little")
    return data


def samples(path):
    data = path.read_bytes()
    at = data.index(b"data")
    return data[at + 8:at + 8 + int.from_bytes(data[at + 4:at + 8], "little")]


def check_adpcm(d):
    """ffmpeg does not regard how many samples a WAV or MOV file states, and gives those that
    fill up the last block, too."""
    count = 33075
    for codec, containers in (("adpcm_ms", ("wav", "avi", "mov", "mkv")), ("adpcm_ima_wav", ("wav", "avi", "mov", "mkv")),
                              ("adpcm_yamaha", ("wav", "avi", "mkv")), ("adpcm_ima_qt", ("mov", "caf"))):
        for channels in (1, 2):
            for container in containers:
                sound = "0.5*sin(2*PI*330*t)+0.2*sin(3000*t*t)" + "|0.4*sin(2*PI*510*t)" * (channels - 1)
                path = make(d / f"sound.{container}", "-f", "lavfi", "-i", f"aevalsrc={sound}:s=44100:d=0.75", "-c:a", codec)
                stream = program("probe", path)["streams"][0]
                assert (stream["codec_name"], stream["sample_rate"], stream["channels"]) == (codec, 44100, channels), (path, stream)
                program("decode", path, "--output", d / "sound.out.wav", "--overwrite")
                found, wanted = samples(d / "sound.out.wav"), run("ffmpeg", "-v", "error", "-i", path, "-f", "s16le", "-")
                whole = 2 * channels * count
                assert found == wanted[:len(found)] and len(found) in (whole, len(wanted)), (path, channels, len(found), len(wanted), whole)
                if container in ("wav", "avi", "mkv"):
                    program("remux", path, "--output", d / "copy.mkv", "--overwrite")
                    assert run("ffmpeg", "-v", "error", "-i", d / "copy.mkv", "-f", "s16le", "-") == found, (path, "copy")
                    # Decoders take a sample of a MOV file for one block, and its description tells for how long it lasts.
                    program("remux", path, "--output", d / "copy.mov", "--overwrite")
                    assert run("ffmpeg", "-v", "error", "-i", d / "copy.mov", "-f", "s16le", "-") == found, (path, "copy")
                    length = float(program("probe", d / "copy.mov")["format"]["duration"])
                    assert abs(length - len(found) / (2 * channels * 44100)) < 0.0011, (path, length)
                program("cut", path, "--start", "0.2", "--end", "0.5", "--output", d / "part.mov", "--overwrite") if container == "caf" else None
    report = program("analyze", d / "sound.wav")
    assert report["loudness"]["status"] == "ok", report["loudness"]
    print("[OK] ADPCM")


def main():
    with tempfile.TemporaryDirectory() as folder:
        d = Path(folder)
        checks = [check_streams, check_animations, check_apng, check_plain_pictures, check_hap, check_h261, check_theora, check_adpcm]
        for check in checks:
            if not sys.argv[1:] or check.__name__.removeprefix("check_") in sys.argv[1:]:
                check(d)
    print("[OK] all")


if __name__ == "__main__":
    main()
