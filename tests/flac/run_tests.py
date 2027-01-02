#!/usr/bin/env python3
"""Compare decoded PCM with the encoder input and the STREAMINFO digest.

The first part is about the decoder alone. The second one is about the programs: a FLAC
file is decoded to WAV, and copied, cut and joined as a track of MP4 and Matroska. The
expected samples are always those that were given to the encoder."""
import hashlib
import itertools
import json
import math
import shutil
from pathlib import Path
import random
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples/flac_decode"


def signal(kind, channels, depth, rate):
    rng = random.Random(9639)
    scale = 1 << (depth - 1)
    pcm = bytearray()
    for i in range(5003):
        t = i / rate
        for ch in range(channels):
            if kind == "silence":
                x = 0
            elif kind == "noise":
                x = rng.randrange(-scale, scale)
            elif kind == "sine":
                x = round((scale - 1) * math.sin(math.tau * (440 + ch * 23) * t))
            else:
                tone = math.sin(math.tau * (220 * t + 75 * t * t) + ch / 16)
                harmonic = math.sin(math.tau * (660 + ch) * t)
                attack = math.exp(-40 * (t % 0.047))
                x = round(scale * ((0.35 + attack * 0.3) * tone + 0.2 * harmonic
                                   + rng.uniform(-0.04, 0.04)))
            pcm.extend(x.to_bytes(depth // 8, "little", signed=True))
    return pcm


def program(name, *args, fails=None):
    """The report of a program, or its error if it has to fail with the code `fails`."""
    r = subprocess.run([ROOT / "target/release" / name, *args], capture_output=True, text=True, timeout=60)
    if (r.returncode != 0) != (fails is not None):
        raise AssertionError((name, args, r.returncode, r.stderr[:300]))
    result = json.loads(r.stderr if fails else r.stdout)
    if fails and result["error"]["code"] != fails:
        raise AssertionError((name, args, fails, result))
    return result


def wav(path):
    """The fields of the fmt chunk and the samples of a WAV file."""
    data = path.read_bytes()
    found, at = {}, 12
    while at < len(data):
        size = struct.unpack_from("<I", data, at + 4)[0]
        found[data[at:at + 4]] = data[at + 8:at + 8 + size]
        at += 8 + size + size % 2
    layout = found[b"fmt "]
    tag, channels, rate, _, block, bits = struct.unpack_from("<HHIIHH", layout)
    valid, mask = struct.unpack_from("<HI", layout, 18) if tag == 0xFFFE else (bits, None)
    return (channels, rate, bits, valid, mask, block), found[b"data"]


# Speakers in the order of RFC 9639, §9.1.3, and as bits of a WAV file.
SPEAKERS = [("mono", 4), ("stereo", 3), ("3.0", 7), ("quad", 0x33), ("5.0", 0x37), ("5.1", 0x3F), ("6.1", 0x70F), ("7.1", 0x63F)]


def encode(path, pcm, channels, rate, bits, *options, speakers=None):
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", f"s{bits}le", "-ar", str(rate),
                    "-ch_layout", speakers or SPEAKERS[channels - 1][0], "-i", "pipe:0", "-c:a", "flac", *options, path], input=pcm, check=True, timeout=30)


def expect(case, found, expected):
    if found != expected:
        raise AssertionError((case, str(found)[:300], str(expected)[:300]))


def programs(tmp):
    src, dst = tmp / "a.flac", tmp / "a.wav"
    for channels, (bits, valid) in itertools.product(range(1, 9), [(16, 16), (32, 24), (32, 32)]):
        pcm = signal("mixture", channels, bits, 48000)
        if valid < bits:
            # The encoder takes the upper bits of each sample of 32 bits.
            keep = -1 << (bits - valid)
            samples = [x & keep for x in struct.unpack(f"<{len(pcm) // 4}i", pcm)]
            pcm = struct.pack(f"<{len(samples)}i", *samples)
            encode(src, pcm, channels, 48000, bits, "-sample_fmt", "s32", "-bits_per_raw_sample", str(valid))
            # In the WAV file they have 24.
            pcm = b"".join(pcm[at + 1:at + 4] for at in range(0, len(pcm), 4))
        else:
            encode(src, pcm, channels, 48000, bits, "-bits_per_raw_sample", str(bits), "-strict", "experimental")
        stated = ((src.read_bytes()[20] & 1) << 4 | src.read_bytes()[21] >> 4) + 1
        expect("bits that the encoder wrote", stated, valid)
        report = program("decode", src, "--output", dst, "--overwrite")
        container = (valid + 7) // 8 * 8
        is_extended = channels > 2 or valid > 16
        mask = SPEAKERS[channels - 1][1] if is_extended else None
        layout, samples = wav(dst)
        expect((channels, valid, "format"), layout, (channels, 48000, container, valid, mask, channels * container // 8))
        expect((channels, valid, "samples"), samples == pcm, True)
        checks = {check["name"]: check["ok"] for check in report["checks"]}
        expect((channels, valid, "source_md5"), checks.get("source_md5"), True)
        found = program("probe", src)["streams"][0]
        expect((channels, valid, "probe"), (found["codec_name"], found["sample_rate"], found["channels"], found["duration"]),
               ("flac", 48000, channels, round(5003 / 48000, 6)))

    # Other speakers are stated in a comment (§8.6.2): left, right, and low frequencies.
    encode(src, signal("sine", 3, 16, 48000), 3, 48000, 16, speakers="2.1")
    program("decode", src, "--output", dst, "--overwrite")
    expect("stated speakers", wav(dst)[0], (3, 48000, 16, 16, 11, 6))

    pcm = signal("mixture", 2, 24, 48000)
    encode(src, pcm, 2, 48000, 24)
    for name in ("a.mp4", "a.mkv", "a.mov"):
        copy = tmp / name
        if name == "a.mov":
            program("remux", tmp / "a.mp4", "--output", copy, "--overwrite")
        else:
            program("remux", src, "--output", copy, "--overwrite")
        program("decode", copy, "--output", dst, "--overwrite")
        expect((name, "OMVA"), wav(dst)[1] == pcm, True)
        read = subprocess.run(["ffmpeg", "-v", "error", "-i", copy, "-f", "s24le", "-"], capture_output=True, timeout=30)
        expect((name, "ffmpeg"), (read.stdout == pcm, read.stderr), (True, b""))
        # Samples 1200 up to 3600.
        part = tmp / f"part{copy.suffix}"
        program("cut", copy, "--start", "0.025", "--end", "0.075", "--output", part, "--overwrite")
        program("decode", part, "--output", dst, "--overwrite")
        expect((name, "cut"), wav(dst)[1] == pcm[1200 * 6:3600 * 6], True)
        both = tmp / f"both{copy.suffix}"
        for what, once in [(copy, pcm), (part, pcm[1200 * 6:3600 * 6])]:
            if what == part and name == "a.mkv":
                # Matroska cannot state that only the middle of a frame is played.
                program("join", part, part, "--output", both, "--overwrite", fails="unsupported_edit_list")
                continue
            program("join", what, what, "--output", both, "--overwrite")
            program("decode", both, "--output", dst, "--overwrite")
            expect((name, "join", what.name), wav(dst)[1] == once * 2, True)

    whole = src.read_bytes()
    bad = tmp / "bad.flac"
    # A second file behind the first one is not part of the sound, and no output has it.
    bad.write_bytes(whole * 2)
    for name, *more in [("remux",), ("cut", "--start", "0", "--end", "0.05"), ("join", bad), ("extract",)]:
        output = tmp / ("lost.m4a" if name == "extract" else "lost.mp4")
        report = program(name, bad, *more, "--output", output, "--overwrite")
        behind = [f"{len(whole)} bytes at the end of the file" in path for path in report["not_carried_over"]]
        expect((name, "bytes at the end"), any(behind), True)
    first = whole.index(b"\xff\xf8", 42)
    wrong_md5 = whole[:30] + bytes([whole[30] ^ 1]) + whole[31:]
    wrong_frame = whole[:first + 900] + bytes([whole[first + 900] ^ 1]) + whole[first + 901:]
    for name, data, code in [("wrong MD5", wrong_md5, "invalid_bitstream"), ("damaged frame", wrong_frame, "invalid_bitstream"),
                             ("cut off", whole[:-500], "truncated")]:
        bad.write_bytes(data)
        (tmp / "bad.wav").unlink(missing_ok=True)
        program("decode", bad, "--output", tmp / "bad.wav", fails=code)
        expect((name, "no output"), (tmp / "bad.wav").exists(), False)
    print("[OK] the programs keep every bit of FLAC, and refuse damaged files")


def written(tmp):
    """decode writes FLAC files. ffmpeg has to find exactly the samples of the source in them."""
    def read(path, bits):
        form = f"s{bits}le"
        r = subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-threads", "1", "-i", path, "-c:a", f"pcm_{form}", "-f", form, "-"], capture_output=True, timeout=60)
        if r.returncode or r.stderr:
            raise AssertionError((path, r.stderr[:300]))
        return r.stdout

    def stored(path, pcm, form, rate, channels, codec, layout=None):
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", form, "-ar", str(rate), "-ch_layout", layout or SPEAKERS[channels - 1][0],
                        "-i", "pipe:0", "-c:a", codec, path], input=pcm, check=True, timeout=60)

    dst = tmp / "new.flac"
    cases = [("wav", channels, bits, 48000) for channels, bits in itertools.product(range(1, 9), (16, 24, 32))]
    cases += [("aiff", 2, 24, 96000), ("mov", 2, 24, 48000), ("mkv", 1, 16, 44100), ("wav", 1, 16, 8000), ("wav", 2, 24, 192000), ("caf", 6, 24, 48000)]
    for ending, channels, bits, rate in cases:
        for kind in ("mixture", "silence", "noise") if (channels, ending) == (2, "wav") else ("mixture",):
            src, pcm = tmp / f"pcm.{ending}", bytes(signal(kind, channels, bits, rate))
            stored(src, pcm, f"s{bits}le", rate, channels, f"pcm_s{bits}{'be' if ending == 'aiff' else 'le'}")
            report = program("decode", src, "--output", dst, "--overwrite")
            case = (ending, channels, bits, rate, kind)
            head = dst.read_bytes()[:42]
            expect((case, "bits stated"), ((head[20] & 1) << 4 | head[21] >> 4) + 1, bits)
            expect((case, "MD5 stated"), head[26:42], hashlib.md5(pcm).digest())
            # ffmpeg keeps 24 bits in the upper part of 32.
            wide = pcm if bits != 24 else b"".join(b"\0" + pcm[at:at + 3] for at in range(0, len(pcm), 3))
            expect((case, "ffmpeg"), read(dst, 16 if bits == 16 else 32) == wide, True)
            checks = {check["name"] for check in report["checks"]}
            expect((case, "checks"), {"data_digest", "pcm_samples", "bits_per_sample", "channel_mask"} <= checks, True)
            expect((case, "stream"), (report["streams"][0]["codec_name"], report["output"]["size"]), ("flac", dst.stat().st_size))
    # The number of threads changes nothing, and neither does a second pass.
    whole = dst.read_bytes()
    again = tmp / "again.flac"
    program("decode", dst, "--output", again, "--overwrite")
    expect("FLAC to FLAC", again.read_bytes() == whole, True)
    if shutil.which("taskset"):
        subprocess.run(["taskset", "-c", "0", ROOT / "target/release/decode", tmp / "pcm.caf", "--output", again, "--overwrite"], check=True, capture_output=True, timeout=60)
        expect("one processor", again.read_bytes() == whole, True)
    # Unusual speakers are named in a comment, and come back.
    pcm = bytes(signal("sine", 3, 16, 48000))
    stored(tmp / "pcm.wav", pcm, "s16le", 48000, 3, "pcm_s16le", "2.1")
    program("decode", tmp / "pcm.wav", "--output", dst, "--overwrite")
    expect("comment", b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x000B" in dst.read_bytes(), True)
    program("decode", dst, "--output", tmp / "back.wav", "--overwrite")
    expect("speakers", wav(tmp / "back.wav"), ((3, 48000, 16, 16, 11, 6), pcm))
    # Lossy sound has the same 16 bits in both kinds of output.
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", tmp / "pcm.wav", "-ac", "2", "-c:a", "aac", tmp / "lossy.m4a"], check=True, timeout=60)
    program("decode", tmp / "lossy.m4a", "--output", tmp / "back.wav", "--overwrite")
    program("decode", tmp / "lossy.m4a", "--output", dst, "--overwrite")
    expect("AAC", read(dst, 16) == wav(tmp / "back.wav")[1], True)
    # Real numbers would lose something, and WAV to WAV has nothing to do.
    stored(tmp / "real.wav", pcm, "s16le", 48000, 3, "pcm_f32le")
    dst.unlink()
    program("decode", tmp / "real.wav", "--output", dst, fails="unsupported_output")
    program("decode", tmp / "pcm.wav", "--output", tmp / "same.wav", fails="unsupported_format")
    expect("no output", (dst.exists(), (tmp / "same.wav").exists()), (False, False))
    print(f"[OK] decode writes {len(cases)} formats as FLAC, and ffmpeg reads the same samples")


def main():
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "flac_decode"], cwd=ROOT, check=True)
    cases = itertools.product([1, 2, 6, 8], [16, 24], [8000, 44100, 48000, 96000, 192000],
                              ["silence", "sine", "noise", "mixture"])
    passed = 0
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / "input.flac"
        dst = Path(tmp) / "output.raw"
        for channels, depth, rate, kind in cases:
            pcm = signal(kind, channels, depth, rate)
            for level in (0, 5, 8, 12):
                case = (channels, depth, rate, kind, level)
                subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", f"s{depth}le",
                                "-ar", str(rate), "-ac", str(channels), "-i", "pipe:0",
                                "-c:a", "flac", "-compression_level", str(level), src],
                               input=pcm, check=True, timeout=30)
                subprocess.run([DEC, src, dst], check=True, timeout=10)
                data = dst.read_bytes()
                header = src.read_bytes()[:42]
                if header[:4] != b"fLaC" or (header[20] >> 1 & 7) + 1 != channels:
                    raise AssertionError((case, "wrong stream or channels"))
                if ((header[20] & 1) << 4 | header[21] >> 4) + 1 != depth:
                    raise AssertionError((case, "wrong bit depth"))
                if int.from_bytes(header[18:21], "big") >> 4 != rate:
                    raise AssertionError((case, "wrong sample rate"))
                if data != pcm or hashlib.md5(data).digest() != header[26:42]:
                    raise AssertionError((case, "PCM or MD5 mismatch"))
                passed += 1
        print(f"[OK] {passed} FLAC files matched the input bytes and STREAMINFO MD5")
        programs(Path(tmp))
        written(Path(tmp))


if __name__ == "__main__":
    main()
