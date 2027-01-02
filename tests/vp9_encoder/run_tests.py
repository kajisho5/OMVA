"""Compare source samples with both independent decodes of each IVF file."""
import random
import struct
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'target' / 'release' / 'examples'


def run(*args):
    subprocess.run(args, cwd=ROOT, timeout=90, check=True)


def picture(w, h, depth, sampling):
    rng = random.Random(808 + depth * 4 + sampling)
    cw, ch = [(0, 0), ((w+1)//2, (h+1)//2), ((w+1)//2, h), (w, h), (w, (h+1)//2)][sampling]
    n = w * h + 2 * cw * ch
    maximum = (1 << depth) - 1
    width = (depth + 7) // 8
    samples = [0]*n + [maximum]*n + [1 << (depth-1)]*n
    samples.extend(rng.randrange(maximum + 1) for _ in range(n))
    samples.extend(samples[-n:])
    samples.extend(samples[-n:])
    samples.extend(i & maximum for i in range(n))
    samples.extend((i % 2)*maximum for i in range(n))
    samples[2*n:3*n] = samples[n:2*n]
    return b''.join(v.to_bytes(width, 'little') for v in samples)


def check(folder, w, h, depth, sampling):
    raw = picture(w, h, depth, sampling)
    src, ivf, dst = (folder / name for name in ('in.yuv', 'stream.ivf', 'decoded.yuv'))
    src.write_bytes(raw)
    ivf.unlink(missing_ok=True)
    run(BIN/'vp9_encode', str(w), str(h), str(depth), str(sampling), src, ivf)
    data = ivf.read_bytes()
    assert data[:12] == b'DKIF\x00\x00\x20\x00VP90'
    assert struct.unpack_from('<HHIIII', data, 12) == (w, h, 24, 1, 8, 0)
    offset = 32
    for frame in range(8):
        length, timestamp = struct.unpack_from('<IQ', data, offset)
        assert length > 0 and timestamp == frame
        offset += 12 + length
    assert offset == len(data)
    for command in ([BIN/'vp9_decode', ivf, dst],
                    ['ffmpeg', '-v', 'error', '-xerror', '-i', ivf, '-f', 'rawvideo', dst]):
        run(*command)
        if dst.read_bytes() != raw:
            raise AssertionError((command[0], w, h, depth, sampling))
        dst.unlink()


def lossy(folder, depth, w=130, h=98):
    src, ivf, dst = (folder / name for name in ('in.yuv', 'stream.ivf', 'decoded.yuv'))
    pix = 'yuv420p' if depth == 8 else 'yuv420p10le'
    run('ffmpeg', '-v', 'error', '-y', '-f', 'lavfi', '-i',
        f'testsrc2=size={w}x{h}:rate=25,format={pix}', '-frames:v', '8', '-f', 'rawvideo', src)
    sizes = []
    for options in [('--qp', '35'), ('--qp', '190'), ('--bitrate', '70000', '25')]:
        ivf.unlink(missing_ok=True)
        run(BIN/'vp9_encode', str(w), str(h), str(depth), '1', src, ivf, *options)
        sizes.append(ivf.stat().st_size)
        run(BIN/'vp9_decode', ivf, dst)
        decoded = dst.read_bytes()
        dst.unlink()
        run('ffmpeg', '-v', 'error', '-xerror', '-i', ivf, '-f', 'rawvideo', dst)
        if len(decoded) != src.stat().st_size or dst.read_bytes() != decoded:
            raise AssertionError((depth, options))
        dst.unlink()
    if sizes[0] <= sizes[1]:
        raise AssertionError((depth, sizes))


def invalid_last_batch(folder):
    raw, out = folder/'late.yuv', folder/'late.ivf'
    # Four valid 4:2:0 pictures and an out-of-range fifth sample.
    raw.write_bytes(bytes(28) + (1024).to_bytes(2, 'little'))
    cmd = [BIN/'vp9_encode', '1', '1', '10', '1', raw, out]
    result = subprocess.run(cmd, capture_output=True, timeout=10)
    assert result.returncode == 1 and b'exceeds 10 bits' in result.stderr
    assert not out.exists() and not list(folder.glob('late.ivf.*.part'))
    raw.write_bytes(b'')
    assert subprocess.run(cmd, capture_output=True, timeout=10).returncode == 1
    assert not out.exists()
    out.write_bytes(b'keep')
    raw.write_bytes(bytes(30))
    assert subprocess.run(cmd, capture_output=True, timeout=10).returncode == 1
    assert out.read_bytes() == b'keep'


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--example', 'vp9_encode', '--example', 'vp9_decode')
    with tempfile.TemporaryDirectory() as tmp:
        invalid_last_batch(Path(tmp))
        for bits in (8, 10, 12):
            for fmt in range(1,5):
                for width, height in [(1, 1), (63, 75), (135, 67)]:
                    check(Path(tmp), width, height, bits, fmt)
        print('VP9: both decoders matched 288 input pictures')
        for bits in (8, 10):
            lossy(Path(tmp), bits)
            lossy(Path(tmp), bits, 32, 32)
        print('VP9: both decoders agreed on 96 quantized pictures')
