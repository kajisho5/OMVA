"""Verify VP8 display order, all profiles, partition layouts and damaged input."""
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
PROGRAM = TARGET / "release/examples" / ("vp8_speed.exe" if os.name == "nt" else "vp8_speed")
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-y"]


def run(*args, data=None):
    result = subprocess.run(args, cwd=ROOT, input=data, capture_output=True, timeout=120)
    if result.returncode or result.stderr:
        raise AssertionError(f"{args} returned {result.returncode}, stderr {result.stderr[:1024]!r}")
    return result.stdout


def packets(data):
    assert data[:12] == b"DKIF\0\0 \0VP80"
    pos = 32
    while pos < len(data):
        size, = struct.unpack_from("<I", data, pos)
        pos += 12
        assert 0 < size <= len(data) - pos
        yield data[pos:pos+size]
        pos += size


def ivf(header, frames):
    return header[:24] + struct.pack("<II", len(frames), 0) + b"".join(
        struct.pack("<IQ", len(packet), i) + packet for i, packet in enumerate(frames))


def token_layout(key):
    # RFC 6386 §§7.2 and 9.1–9.5. Before log2_nbr_of_dct_partitions
    # all flags and literals use probability 128. Check the generated
    # stream's partition count independently of the encoder options.
    assert key[0] & 1 == 0 and key[3:6] == b"\x9d\x01\x2a"
    end = 10 + (int.from_bytes(key[:3], "little") >> 5)
    value, width, at = key[10], 255, 88

    def read(n=1):
        nonlocal value, width, at
        result = 0
        for _ in range(n):
            cut = (width+1)//2
            one = value >= cut
            result = 2*result + one
            if one:
                value -= cut
                width -= cut
            else:
                width = cut
            if width < 128:
                assert at < 8*end
                value = 2*value + ((key[at//8] >> (7-at%8)) & 1)
                width *= 2
                at += 1
        return result

    read(2)
    if read():
        mapping = read()
        if read():
            read()
            for bits in [8]*4 + [7]*4:
                if read():
                    read(bits)
        if mapping:
            for _ in range(3):
                if read():
                    read(8)
    read(10)
    if read() and read():
        for _ in range(8):
            if read():
                read(7)
    count = 1 << read(2)
    start = end + 3*(count-1)
    lengths = [int.from_bytes(key[i:i+3], "little") for i in range(end, start, 3)]
    lengths.append(len(key)-start-sum(lengths))
    assert min(lengths) > 0
    return end, start, lengths


def size(w, h):
    return w*h + 2*((w+1)//2)*((h+1)//2)


def signal(w, h, count):
    data = bytearray()
    for t in range(count):
        for p in range(3):
            width, height = (w, h) if p == 0 else ((w+1)//2, (h+1)//2)
            for y in range(height):
                for x in range(width):
                    j = ((x+5*t) % width) + width*((y+3*t) % height) + p*111
                    data.append((11*j + (j*j >> 4) if x < width//2 else 13*y-7*t+x) & 255)
    return bytes(data)


def encode(path, w, h, count, profile, partitions, data=None):
    if data is None:
        source = ["-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate=24"]
    else:
        assert len(data) == count*size(w, h)
        source = ["-f", "rawvideo", "-video_size", f"{w}x{h}", "-pixel_format", "yuv420p", "-i", "-"]
    run(*FF, *source, "-frames:v", str(count), "-c:v", "libvpx", "-profile:v", str(profile),
        "-threads", "1", "-slices", str(partitions), "-lag-in-frames", "0", "-g", "24",
        "-deadline", "good", "-cpu-used", "4", "-b:v", "4M" if w >= 1000 else "800k", path, data=data)
    data = path.read_bytes()
    frames = list(packets(data))
    assert len(frames) == count and all(((v[0] >> 1) & 7) == profile for v in frames)
    assert len(token_layout(frames[0])[2]) == partitions
    return data, frames


def check(path, w, h, count, source=None):
    ref = run(*FF, "-c:v", "vp8", "-i", path, "-fps_mode", "passthrough",
              "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    assert len(ref) == size(w, h)*count, (path, len(ref), count)
    if source is not None:
        assert ref == source, "known input differs from the reference decode"
    output = path.with_suffix(".yuv")
    run(PROGRAM, path, output)
    actual = output.read_bytes()
    output.unlink()
    if actual != ref:
        at = next((i for i, (a, b) in enumerate(zip(actual, ref)) if a != b), min(len(actual), len(ref)))
        raise AssertionError(f"{path.name} at byte {at}, lengths {len(actual)} and {len(ref)}")
    timing = json.loads(run(PROGRAM, "--bench", path))
    assert timing["frames"] == count and timing["elapsed_ns"] > 0
    print("ok", path.name, count, "shown frames")
    return ref


def odd(folder):
    keys = []
    w, h, count = 177, 131, 6
    src = signal(w, h, count)
    for version in range(4):
        for n in (1, 2, 4, 8):
            path = folder / f"odd-v{version}-p{n}.ivf"
            _, frames = encode(path, w, h, count, version, n, src)
            check(path, w, h, count)
            if n == 1:
                keys.append(frames[0])
    return keys


def hd(folder):
    path = folder / "1080p.ivf"
    data, frames = encode(path, 1920, 1080, 8, 0, 8)
    assert all(v[0] & 16 for v in frames) and all(v[0] & 1 for v in frames[1:])
    ref = check(path, 1920, 1080, 8)
    # Suppress display of the key and an inter frame (§9.1), leaving
    # reference pictures and all predictions unchanged.
    hidden = {0, 4}
    modified = [bytes([v[0] & 0xef])+v[1:] if i in hidden else v for i, v in enumerate(frames)]
    path = folder / "hidden.ivf"
    path.write_bytes(ivf(data, modified))
    n = size(1920, 1080)
    shown = b"".join(ref[i*n:(i+1)*n] for i in range(8) if i not in hidden)
    check(path, 1920, 1080, 6, shown)
    return data, frames


def cut_tokens(key):
    # Keep the mode stream and partition roster intact. Shorten one
    # selected token partition so a reader must run out during decoding.
    end, start, lengths = token_layout(key)
    for i, length in enumerate(lengths):
        assert length > 16
        chunk = bytearray(key[:start+length//2] + key[start+length:])
        if i+1 < len(lengths):
            chunk[end+3*i:end+3*i+3] = (length//2).to_bytes(3, "little")
        yield bytes(chunk)
        start += length


def damaged(folder, keys, data, frames):
    path = folder / "damaged.ivf"
    short = []
    for key in keys:
        _, start, lengths = token_layout(key)
        assert len(lengths) == 1 and lengths[0] > 2048
        short.extend(key[:i] for i in range(1, 129))
        # Preserve the entire first partition for most truncations.
        short.extend(key[:start+i] for i in range(1, 897))
    # A 1080p key with eight partitions exercises the large-picture
    # path, including error replay on machines with multiple workers.
    large = list(cut_tokens(frames[0]))
    bad = sorted(set(short+large))
    assert len(bad) > 2048
    path.write_bytes(ivf(data, bad))
    assert json.loads(run(PROGRAM, "--check-corrupt", path)) == {"rejected": len(bad)}
    print("ok rejected", len(bad), "distinct VP8 packets")
    output = folder / "kept.raw"
    output.write_bytes(b"keep")

    def reject(broken):
        path.write_bytes(broken)
        result = subprocess.run([PROGRAM, path, output], capture_output=True, timeout=20)
        assert result.returncode == 1, result.stderr
        error = json.loads(result.stderr)["error"]
        assert error["code"] == "invalid_bitstream" and error["message"]
        assert output.read_bytes() == b"keep" and not list(folder.glob("kept.raw.*.part"))
        return error["message"]

    for v in large:
        message = reject(ivf(data, [v]))
        assert "partition ends at bit" in message, message
        assert reject(ivf(data, [v])) == message
    for broken in (data[:43], data[:-1], ivf(data, [frames[0], b"\0"]), data[:32]+b"\xff"*4+data[36:]):
        reject(broken)
    print("ok repeatable token errors and atomic output on failure")


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "vp8_speed"], cwd=ROOT, check=True)
    print(run("ffmpeg", "-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        path = folder / "gray.ivf"
        src = bytes([128])*(size(64, 64)*3)
        encode(path, 64, 64, 3, 0, 1, src)
        check(path, 64, 64, 3, src)
        keys = odd(folder)
        data, frames = hd(folder)
        path = folder / "large.ivf"
        encode(path, 3840, 2160, 3, 0, 4)
        check(path, 3840, 2160, 3)
        damaged(folder, keys, data, frames)


if __name__ == "__main__":
    main()
