"""Compare source samples with both independent decodes of each IVF file."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'target' / 'release' / 'examples'


def run(*args):
    subprocess.run(args, cwd=ROOT, timeout=90, check=True)


def picture(w, h, depth, sampling):
    rng = random.Random(808 + depth * 4 + sampling)
    cw, ch = [(0, 0), ((w+1)//2, (h+1)//2), ((w+1)//2, h), (w, h)][sampling]
    n = w * h + 2 * cw * ch
    maximum = (1 << depth) - 1
    width = (depth + 7) // 8
    samples = [0]*n + [maximum]*n + [1 << (depth-1)]*n
    samples.extend(rng.randrange(maximum + 1) for _ in range(n))
    samples.extend(i & maximum for i in range(n))
    samples.extend((i % 2)*maximum for i in range(n))
    return b''.join(v.to_bytes(width, 'little') for v in samples)


def check(folder, w, h, depth, sampling):
    raw = picture(w, h, depth, sampling)
    src, ivf, dst = (folder / name for name in ('in.yuv', 'stream.ivf', 'decoded.yuv'))
    src.write_bytes(raw)
    ivf.unlink(missing_ok=True)
    run(BIN/'av1_encode', str(w), str(h), str(depth), str(sampling), src, ivf)
    for command in ([BIN/'av1_decode', ivf, dst],
                    ['ffmpeg', '-v', 'error', '-xerror', '-i', ivf, '-f', 'rawvideo', dst]):
        run(*command)
        if dst.read_bytes() != raw:
            raise AssertionError((command[0], w, h, depth, sampling))
        dst.unlink()


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--example', 'av1_encode', '--example', 'av1_decode')
    with tempfile.TemporaryDirectory() as tmp:
        for bits in (8, 10, 12):
            for fmt in range(4):
                for width, height in [(1, 1), (63, 75), (135, 67)]:
                    check(Path(tmp), width, height, bits, fmt)
        print('AV1: both decoders matched 216 input pictures')
