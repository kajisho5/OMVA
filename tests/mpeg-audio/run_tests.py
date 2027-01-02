"""ISO/IEC 11172-3 elementary frames and independent FFmpeg PCM comparisons."""
import argparse
import array
from collections import Counter
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import movies

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
PROGRAM = TARGET / "release/examples" / ("mpeg_audio_codec.exe" if os.name == "nt" else "mpeg_audio_codec")
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-y"]
MPEG1 = (44100, 48000, 32000)
MPEG2 = (22050, 24000, 16000)
RATES = MPEG1 + MPEG2
BITRATES = {
    (1, 1): tuple(range(32, 449, 32)),
    (1, 2): (32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384),
    (2, 1): (32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256),
    (2, 2): (8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160),
}


def run(*args, data=None):
    result = subprocess.run(args, input=data, capture_output=True, cwd=ROOT, timeout=90)
    if result.returncode or result.stderr:
        raise AssertionError(f"{args} returned {result.returncode}, stderr {result.stderr[:2048]!r}")
    return result.stdout


def number(value, n):
    assert 0 <= value < 1 << n
    return format(value, f"0{n}b")


def crc16(bits):
    # ISO/IEC 11172-3 §2.4.3.1 and Table B.5, MSB first.
    state = 65535
    for bit in bits:
        outgoing = int(bit) ^ (state >> 15)
        state = (state << 1) & 65535
        if outgoing:
            state ^= 0x8005
    return state


def frame(layer, index, rate, kbps, mode, ext, protected, body, crc, free=False):
    # Frame slots, padding and channel modes from §2.4.2.3.
    version = 1 if rate in MPEG1 else 2
    bitrate = 0 if free else BITRATES[version, layer].index(kbps)+1
    unit = 4 if layer == 1 else 1
    num = (12 if layer == 1 else 144)*1000*kbps
    slots = (index+1)*num//rate - index*num//rate
    padding = slots-num//rate
    h = bytes([255, 0xe0 | (4-version) << 3 | (4-layer) << 1 | (not crc),
               bitrate << 4 | RATES.index(rate) % 3 << 2 | padding << 1, mode << 6 | ext << 4])
    if crc:
        check = crc16(number(int.from_bytes(h[2:4], "big"), 16)+protected)
        h += struct.pack(">H", check)
    bits = protected + body
    count = unit*slots-len(h)
    assert len(bits) <= 8*count
    return h + int(bits.ljust(8*count, "0"), 2).to_bytes(count, "big")


def mp1(rate, kbps, mode, ext, crc, silent=False, free=False):
    # §2.4.1.5. Above the joint stereo bound one sample applies to
    # both channels, but each channel retains a distinct scale factor.
    channels = 1 if mode == 3 else 2
    bound = 4*(ext+1) if mode == 1 else 32
    frames = []
    for i in range(8):
        widths = {} if silent else {b: 2+(j*2+3*i) % 14 for j, b in enumerate((0, 1, 4, 8, 12, 16, 31))}
        pairs = [(b, c) for b in range(32) for c in range(channels if b < bound else 1)]
        allocation = "".join(number(widths.get(b, 1)-1, 4) for b, _ in pairs)
        scales = "".join(number(12+3*c+b%5, 6) for b in widths for c in range(channels))
        samples = []
        for t in range(12):
            for b, c in pairs:
                if b in widths:
                    n = widths[b]
                    value = (37*t+111*i+13*b+19*c) % ((1 << n)-1)
                    samples.append(number(value, n))
        frames.append(frame(1, i, rate, kbps, mode, ext, allocation, scales+"".join(samples), crc, free))
    return frames


def grouped(ext, crc, rate=48000, kbps=192, free=False):
    # §2.4.1.6 and Tables B.2a–b, B.4. Exercise the 3-, 5- and 9-level
    # triplets, separate 7-level codes and all four scale selections.
    bound = 4*(ext+1)
    widths = [4]*11 + [3]*12 + [2]*(4 if rate == 48000 else 7)
    classes = {0: (1, 3), 2: (2, 7), 3: (2, 5), 4: (4, 9), 7: (3, 7),
               8: (1, 3), 12: (2, 5), 16: (4, 9), 23: (2, 5), 26: (1, 3)}
    if rate in MPEG2:
        # ITU-T J.52 (07/96) Annex A, also EN 300 401 Table 15 at 24 kHz.
        widths = [4]*4 + [3]*7 + [2]*19
        classes.update({2: (3, 7), 4: (3, 9), 7: (2, 5), 16: (3, 9)})
    pairs = [(b, c) for b in range(len(widths)) for c in range(2 if b < bound else 1)]
    allocation = "".join(number(classes.get(b, (0, 0))[0], widths[b]) for b, _ in pairs)
    frames = []
    for i in range(6):
        selectors = {(b, c): (i+b+c) % 4 for b in classes for c in range(2)}
        scfsi = "".join(number(v, 2) for v in selectors.values())
        scales = "".join(number(13+2*c+j, 6) for (b, c), sel in selectors.items()
                         for j in range((3, 2, 1, 2)[sel]))
        samples = []
        for g in range(12):
            for b, c in pairs:
                if b not in classes:
                    continue
                levels = classes[b][1]
                abc = [(i*7+g*11+b*5+c+2*j) % levels for j in range(3)]
                if levels == 7:
                    samples.extend(number(v, 3) for v in abc)
                else:
                    code = sum(v*levels**j for j, v in enumerate(abc))
                    samples.append(number(code, {3: 5, 5: 7, 9: 10}[levels]))
        frames.append(frame(2, i, rate, kbps, 1, ext, allocation+scfsi, scales+"".join(samples), crc, free))
    return frames


def reference(stream, layer, strict_crc=False):
    return run(*FF, *(["-err_detect", "crccheck+explode"] if strict_crc else []), "-f", "mp3", "-c:a", f"mp{layer}", "-i", "-",
               "-c:a", "pcm_s16le", "-f", "s16le", "-", data=stream)


def samples(data):
    pcm = array.array("h")
    pcm.frombytes(data)
    if sys.byteorder != "little":
        pcm.byteswap()
    return pcm


def signal(channels, frames):
    # An isolated impulse measures delay without ambiguity from the
    # periodic section. The two channels use different pure tones.
    pcm = array.array("h")
    for i in range(frames*1152):
        for c in range(channels):
            if i >= 2304:
                value = round(10000*math.sin(math.tau*(i-2304)/(32 if c == 0 else 24)))
            else:
                value = 24000 if i == 400+100*c else 0
            pcm.append(value)
    if sys.byteorder != "little":
        pcm.byteswap()
    return pcm.tobytes()


def ff_encode(pcm, rate, channels, kbps):
    return run(*FF, "-f", "s16le", "-ar", str(rate), "-ac", str(channels), "-i", "-",
               "-c:a", "mp2", "-b:a", f"{kbps}k", "-f", "mp2", "-", data=pcm)


ERRORS = Counter()
TOTALS = Counter()


def compare(folder, stream, layer, channels, count, label, strict_crc=False):
    src = folder / f"input.mp{layer}"
    dst = folder / "decoded.s16le"
    src.write_bytes(stream)
    run(PROGRAM, "decode", src, dst)
    ours = samples(dst.read_bytes())
    theirs = samples(reference(stream, layer, strict_crc))
    expected = count*channels*(384 if layer == 1 else 1152)
    assert len(ours) == len(theirs) == expected, (label, len(ours), len(theirs), expected)
    distribution = Counter(a-b for a, b in zip(ours, theirs))
    if max(map(abs, distribution)) > 1:
        i = next(i for i, (a, b) in enumerate(zip(ours, theirs)) if abs(a-b) > 1)
        raise AssertionError(f"{label} sample {i} has OMVA {ours[i]}, FFmpeg {theirs[i]}, {distribution}")
    ERRORS.update(distribution)
    TOTALS.update(streams=1, frames=count, samples=expected)
    return theirs


def known(folder):
    silent = mp1(48000, 192, 3, 0, False, True)
    pcm = compare(folder, b"".join(silent), 1, 1, len(silent), "Layer I silence")
    assert not any(pcm) and not any((folder/"decoded.s16le").read_bytes())
    streams = 1
    for rate in RATES:
        for mode, ext in [(0, 0), (2, 0), (3, 0)] + [(1, x) for x in range(4)]:
            kbps = (384 if mode == 3 else 320) if rate in MPEG1 else (160 if mode == 3 else 192)
            crc = mode != 1 or ext % 2 == 0
            frames = mp1(rate, kbps, mode, ext, crc)
            label = f"Layer I {rate} Hz mode {mode} extension {ext}"
            # FFmpeg 9.1's optional strict Layer I CRC check rejects
            # joint stereo. Keep the normal PCM comparison for that mode
            # and check its bit allocation CRC with our decoder below.
            compare(folder, b"".join(frames), 1, 1 if mode == 3 else 2,
                    len(frames), label, strict_crc=crc and mode != 1)
            streams += 1
    print("ok Layer I", streams, "streams including all four intensity stereo boundaries")
    for ext in range(4):
        frames = grouped(ext, True)
        compare(folder, b"".join(frames), 2, 2, len(frames), f"grouped joint stereo {ext}", True)
    print("ok Layer II grouped triplets and scale selections")


def check_encoded(stream, rate, channels, kbps, count, crc, mode=None):
    version = 1 if rate in MPEG1 else 2
    second = 0xfd if version == 1 else 0xf5
    third = (BITRATES[version, 2].index(kbps)+1) << 4 | RATES.index(rate) % 3 << 2
    pos = 0
    for i in range(count):
        head = stream[pos:pos+4]
        assert len(head) == 4 and head[:2] == bytes([255, second-int(crc)])
        assert head[2] & 0xfc == third and (head[3] >> 6 == 3) == (channels == 1)
        if mode is not None:
            assert head[3] >> 4 == mode, (rate, channels, kbps, i, head, mode)
        pos += 144000*kbps//rate + ((head[2] >> 1) & 1)
        assert pos == (i+1)*144000*kbps//rate, (rate, channels, kbps, i, pos)
    assert pos == len(stream)


def quality(source, decoded, channels):
    # Use the pulse peak to align the stable portion of the tones.
    # Check each channel separately so a swap cannot hide in the mean.
    clean = samples(source)
    delays, snrs = [], []
    for c in range(channels):
        y = decoded[c::channels]
        delay = max(range(2000), key=lambda j: abs(y[j])) - (400+100*c)
        assert 0 <= delay < 1152, delay
        x = clean[c::channels][3456:-1152]
        error = sum((a-b)**2 for a, b in zip(x, y[3456+delay:]))
        snrs.append(10*math.log10(sum(a*a for a in x)/max(error, 1)))
        delays.append(delay)
    return delays, snrs


def layer2(folder):
    n = 8
    cases = 0
    observed = []
    for rate in RATES:
        for channels in (1, 2):
            pcm = signal(channels, n)
            raw = folder / "signal.s16le"
            raw.write_bytes(pcm)
            if rate in MPEG1:
                bitrates = (32, 64, 96, 192) if channels == 1 else (64, 128, 192, 384)
            else:
                bitrates = (16, 64, 96, 160)
            for kbps in bitrates:
                label = f"{rate} Hz {channels} ch {kbps} kbps"
                stream = ff_encode(pcm, rate, channels, kbps)
                ref = compare(folder, stream, 2, channels, n, "FFmpeg encode "+label)
                crc = kbps in (64, 96, 192)
                out = folder / "encoded.mp2"
                run(PROGRAM, "encode", str(rate), str(channels), str(kbps), raw, out, *(["--crc"] if crc else []))
                encoded = out.read_bytes()
                check_encoded(encoded, rate, channels, kbps, n, crc)
                decoded = compare(folder, encoded, 2, channels, n, "OMVA encode "+label, crc)
                if kbps == bitrates[-1]:
                    delays, snrs = quality(pcm, decoded, channels)
                    ff_delays, ff_snrs = quality(pcm, ref, channels)
                    print(label, "delays", delays, "tone SNR dB", [round(x, 2) for x in snrs],
                          "FFmpeg", ff_delays, [round(x, 2) for x in ff_snrs])
                    assert all(v == 481 for v in delays+ff_delays)
                    assert min(snrs) > 20
                    observed.extend(snrs)
                cases += 1
    print("ok Layer II", cases, "formats both ways, high-rate tone SNR range",
          round(min(observed), 2), "to", round(max(observed), 2), "dB")


def stereo_modes(folder):
    n = 8
    raw, out = folder / "stereo.s16le", folder / "stereo.mp2"
    raw.write_bytes(signal(2, n))
    # Expected high four bits are mode and mode_extension.
    modes = {"stereo": 0, "dual": 8, "4": 4, "8": 5, "12": 6, "16": 7}
    cases = 0
    for rate, kbps in ((48000, 192), (44100, 192), (24000, 128), (48000, 64), (32000, 96)):
        for opt, bits in modes.items():
            if kbps <= 96 and bits in (5, 6, 7) and not (rate == 32000 and bits == 5):
                continue
            flags = ["--mode", opt, "--crc"] if cases % 2 else ["--crc", "--mode", opt]
            run(PROGRAM, "encode", str(rate), "2", str(kbps), raw, out, *flags)
            stream = out.read_bytes()
            check_encoded(stream, rate, 2, kbps, n, True, bits)
            compare(folder, stream, 2, 2, n, f"mode {opt} at {rate} Hz {kbps} kbps", True)
            cases += 1
    for channels, kbps, opt in ((1, 96, "dual"), (2, 64, "8"), (2, 192, "5")):
        out.write_bytes(b"keep")
        proc = subprocess.run([PROGRAM, "encode", "48000", str(channels), str(kbps),
                               raw, out, "--mode", opt], cwd=ROOT, capture_output=True, timeout=15)
        assert proc.returncode == 1 and json.loads(proc.stderr)["error"]["message"]
        assert out.read_bytes() == b"keep"
    print("ok Layer II", cases, "explicit stereo, dual and joint stereo settings with CRC")


def free_format(folder):
    # §2.4.2.3. Supply the base frame length explicitly. At 44.1 kHz
    # both sizes occur, so ignoring padding would lose synchronization.
    path, out = folder / "free.mpa", folder / "free.s16le"

    def reject(*args):
        out.write_bytes(b"keep")
        proc = subprocess.run([PROGRAM, "decode", path, out, *args], cwd=ROOT,
                              capture_output=True, timeout=15)
        assert proc.returncode == 1, proc.stderr
        assert json.loads(proc.stderr)["error"]["message"]
        assert out.read_bytes() == b"keep" and not list(folder.glob("free.s16le.*.part"))

    total = 0
    errors = Counter()
    for rate in RATES:
        high = rate in MPEG1
        for layer in (1, 2):
            if layer == 1:
                free = mp1(rate, 328 if high else 201, 0, 0, True, free=True)
                indexed = mp1(rate, 320 if high else 192, 0, 0, True)
                maximum = 448 if high else 256
                slot = 4
            else:
                free = grouped(0, True, rate, 197 if high else 157, free=True)
                indexed = grouped(0, True, rate, 192 if high else 160)
                maximum = 384 if high else 160
                slot = 1
            base = len(free[0])
            assert all(v[2] >> 4 == 0 for v in free)
            if rate in (44100, 22050):
                assert len(set(map(len, free))) == 2
            # The same samples with an indexed bitrate provide a reference
            # usable by FFmpeg with B.2a at 48 kHz, B.2b at 32/44.1 kHz
            # or the LSF allocations at 16/22.05/24 kHz.
            expected = reference(b"".join(indexed), layer, True)
            assert any(expected)
            path.write_bytes(b"".join(free))
            run(PROGRAM, "decode", path, out, "--free-bytes", str(base))
            got = out.read_bytes()
            assert len(got) == len(expected)
            error = Counter(a-b for a, b in zip(samples(got), samples(expected)))
            assert max(map(abs, error)) <= 1, (rate, layer, error)
            errors.update(error)
            total += len(free)
            reject()
            for invalid in (0, 3, base-1, 2**32-1):
                reject("--free-bytes", str(invalid))
            path.write_bytes(b"".join(indexed))
            reject("--free-bytes", str(base))
            # All-zero allocation fields give exactly zero PCM in either
            # layer, independent of the ancillary bytes left in each slot.
            quiet = [frame(layer, i, rate, maximum, 3, 0, "", "", False, free=True) for i in range(8)]
            path.write_bytes(b"".join(quiet))
            run(PROGRAM, "decode", path, out, "--free-bytes", str(len(quiet[0])))
            assert out.read_bytes() == bytes(2*len(quiet)*(384 if layer == 1 else 1152))
            total += len(quiet)
            # Exceed the maximum allowed size by one slot on a complete
            # unpadded frame. A simple length check would accept this.
            path.write_bytes(quiet[0]+bytes(slot))
            reject("--free-bytes", str(len(quiet[0])+slot))
    print("ok free format", total, "frames, silence and indexed equivalents at all rates,",
          "OMVA minus FFmpeg for indexed equivalents", dict(sorted(errors.items())))


def damaged(folder):
    # Each damaged CRC belongs to a complete frame with valid sizes.
    protected = [mp1(48000, 320, 1, 1, True)[0], grouped(2, True)[0]]
    bad = set()
    for frame_data in protected:
        crc = int.from_bytes(frame_data[4:6], "big")
        for delta in range(1, 1025):
            bad.add(frame_data[:4]+struct.pack(">H", crc ^ delta)+frame_data[6:])
        bad.update(frame_data[:i] for i in range(1, len(frame_data)))
    # Layer I allocation 15 is forbidden (§2.4.2.5). Exercise every
    # channel and subband location on an otherwise silent frame.
    silent = mp1(48000, 320, 0, 0, False, True)[0]
    for i in range(64):
        damaged_frame = bytearray(silent)
        damaged_frame[4+i//2] |= 15 << (4 if i % 2 == 0 else 0)
        bad.add(bytes(damaged_frame))
    # One 3-level grouped band. A five-bit code can represent five
    # integers that have no corresponding triplet (Table B.4).
    for value in range(27, 32):
        bad.add(frame(2, 0, 48000, 96, 3, 0, "0001"+"0"*84+"10",
                      number(12, 6)+number(value, 5)+"0"*55, False))
    assert len(bad) >= 2048
    batch = folder / "bad.batch"
    batch.write_bytes(b"".join(struct.pack("<I", len(x))+x for x in sorted(bad)))
    assert json.loads(run(PROGRAM, "--check-corrupt", batch)) == {"rejected": len(bad)}

    output = folder / "keep"
    output.write_bytes(b"untouched")

    def fail(*args):
        res = subprocess.run([PROGRAM, *args], cwd=ROOT, timeout=15, capture_output=True)
        assert res.returncode == 1, (res.returncode, res.stderr)
        error = json.loads(res.stderr)["error"]
        assert error["code"] == "invalid_bitstream" and error["message"]
        assert output.read_bytes() == b"untouched" and not list(folder.glob("keep.*.part"))
        return error["message"]

    path = folder / "damaged"
    for good in protected:
        corrupt = bytearray(good)
        corrupt[5] ^= 1
        path.write_bytes(good+corrupt)
        assert "CRC" in fail("decode", path, output)
        path.write_bytes(good+good[:-1])
        fail("decode", path, output)
    path.write_bytes(bytes(1152*4+1))
    fail("encode", "48000", "2", "192", path, output)
    print("ok rejected", len(bad), "distinct damaged frames and preserved output on error")


def sound_of(path, folder, *options):
    """The report of decode, and the samples that it wrote."""
    output = folder / "sound.wav"
    report = movies.program("decode", path, "--output", output, "--overwrite", *options)
    data = output.read_bytes()
    assert data[36:40] == b"data", path
    return report, samples(data[44:])


def programs(folder):
    """Layers I and II as files, and as the sound of every container that holds them."""
    pictures = ["-f", "lavfi", "-i", "testsrc=s=64x48:r=25:d=1.2", "-c:v", "mpeg2video"]
    for rate, channels, kbps in [(48000, 2, 192), (44100, 2, 224), (32000, 1, 96), (24000, 2, 96), (22050, 1, 48), (16000, 2, 64)]:
        # Long enough to be divided among several threads.
        pcm = signal(channels, 200)
        plain = folder / "sound.mp2"
        plain.write_bytes(ff_encode(pcm, rate, channels, kbps))
        report, expected = sound_of(plain, folder)
        version = "MPEG-1" if rate >= 32000 else "MPEG-2"
        assert (report["decode"]["codec_name"], report["decode"]["profile"]) == ("mp2", f"{version} Layer II"), report["decode"]
        theirs = samples(run(*FF, "-c:a", "mp2float", "-i", plain, "-f", "s16le", "-"))
        # ffmpeg multiplies by 32768 on the way to 16 bits, and decode by 32767.
        worst = max(abs(a - b) for a, b in zip(expected, theirs))
        assert len(expected) == len(theirs) == 200 * 1152 * channels and worst <= 2, (rate, channels, len(expected), len(theirs), worst)
        for ending in ("ts", "mpg", "avi", "mkv", "mp4", "mov"):
            path = folder / f"movie.{ending}"
            video = pictures if ending in ("ts", "mpg") else []
            run(*FF, "-i", plain, *video, "-c:a", "copy", path)
            found = sound_of(path, folder)[1]
            assert len(found) == len(expected) and found == expected, (ending, rate, channels, len(found), len(expected))
        # The part begins within a frame. What sounds into it from the two frames in front is there.
        part = folder / "part.mp4"
        movies.program("cut", folder / "movie.mp4", "--start", "0.3", "--end", "0.5", "--output", part, "--overwrite")
        found = sound_of(part, folder)[1]
        begin, end = round(0.3 * rate) * channels, round(0.5 * rate) * channels
        assert found == expected[begin:end], (rate, channels, len(found), end - begin)
    # Layer I. Its frames are so short that two of them sound into the next one.
    plain = folder / "sound.mp1"
    plain.write_bytes(b"".join(mp1(48000, 320, 0, 0, True) * 25))
    report, found = sound_of(plain, folder)
    theirs = samples(run(*FF, "-c:a", "mp1float", "-f", "mp3", "-i", plain, "-f", "s16le", "-"))
    assert report["decode"]["profile"] == "MPEG-1 Layer I" and len(found) == len(theirs) == 200 * 384 * 2, (report["decode"], len(found), len(theirs))
    assert max(abs(a - b) for a, b in zip(found, theirs)) <= 2
    path = folder / "layer1.mkv"
    run(*FF, "-f", "mp3", "-i", plain, "-c", "copy", path)
    assert sound_of(path, folder)[1] == found
    movies.program("cut", path, "--start", "0.5", "--end", "0.7", "--output", part, "--overwrite")
    assert sound_of(part, folder)[1] == found[24000 * 2:33600 * 2]
    # Programs that measure ask for decode.
    for program in ("loudness", "silence"):
        movies.program(program, plain, fails="decode_required")
    whole = (folder / "sound.mp2").read_bytes()
    for data, code in [(whole[:-100], "truncated"), (whole[:3] + bytes([whole[3] | 1]) + whole[4:], None)]:
        plain.write_bytes(data)
        (folder / "bad.wav").unlink(missing_ok=True)
        result = subprocess.run([TARGET / "release/decode", plain, "--output", folder / "bad.wav"], capture_output=True, text=True, timeout=60)
        error = json.loads(result.stderr)["error"]["code"] if result.returncode else None
        assert error and code in (None, error) and not (folder / "bad.wav").exists(), (error, code)
    print("[OK] decode reads Layers I and II from files and seven containers, and cut keeps their samples")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-build", action="store_true", help="test the existing release example")
    if not parser.parse_args().no_build:
        subprocess.run(["cargo", "build", "--release", "--bins", "--example", "mpeg_audio_codec"], cwd=ROOT, check=True)
    print(run("ffmpeg", "-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        known(folder)
        layer2(folder)
        stereo_modes(folder)
        free_format(folder)
        damaged(folder)
        programs(folder)
    print("ok", dict(TOTALS), "max absolute PCM difference", max(map(abs, ERRORS)),
          "OMVA minus FFmpeg", dict(sorted(ERRORS.items())))


if __name__ == "__main__":
    main()
