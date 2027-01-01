"""Cross-decode generated ProRes frames in both directions."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'target' / 'release' / 'examples'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']


def run(*cmd):
    subprocess.run(cmd, check=True, cwd=ROOT, timeout=90)


def compare(d, depth):
    own = d/'decoded.yuv'
    own.unlink(missing_ok=True)
    run(BIN/'prores_decode', str(depth), d/'stream.pr', own)
    if own.read_bytes() != (d/'expected.yuv').read_bytes():
        raise AssertionError(f'ProRes mismatch at output depth {depth}')


def from_ffmpeg(d, codec, profile, alpha, field):
    fmt = ('yuva' if alpha else 'yuv') + ('444' if profile >= 4 else '422') + 'p10le'
    options = ['-alpha_bits', str(alpha)] if alpha else []
    if field:
        options += ['-flags', '+ildct', '-vf', 'setfield=tff']
    size = '338x96' if field else ('338x80' if alpha else '338x82')
    run(*FF, '-f', 'lavfi', '-i', f'testsrc2=size={size}:rate=24,format={fmt}',
        '-frames:v', '2', '-c:v', codec, '-profile:v', str(profile), *options, d/'stream.mov')
    run(*FF, '-i', d/'stream.mov', '-c:v', 'copy', '-f', 'rawvideo', d/'stream.pr',
        '-f', 'rawvideo', d/'expected.yuv')
    compare(d, 12 if profile >= 4 else 10)


def from_rust(d, depth, chroma, alpha, order, index):
    rng = random.Random(54 + index)
    w, h = 65, 51
    n = (w * (1 + int(alpha != 0)) + 2 * (w if chroma == 3 else (w+1)//2)) * h
    pixels = [rng.randrange(1 << depth) for _ in range(n)]
    if alpha == 8:
        pixels[-w*h:] = [(i % 2)*((1 << depth)-1) for i in range(w*h)]
    src = d/'in.yuv'
    src.write_bytes(b''.join(v.to_bytes((depth+7)//8, 'little') for v in pixels))
    frame = d/'stream.pr'
    frame.unlink(missing_ok=True)
    run(BIN/'prores_encode', *map(str, [w, h, depth, chroma, alpha, order, index]), src, frame)
    run(*FF, '-f', 'image2', '-c:v', 'prores', '-i', frame, '-f', 'rawvideo', d/'expected.yuv')
    compare(d, 10)


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--example', 'prores_encode', '--example', 'prores_decode')
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for codec in ['prores_ks', 'prores_aw']:
            for profile in range(6):
                from_ffmpeg(folder, codec, profile, 0, False)
        for alpha in (8, 16):
            for profile in (4, 5):
                from_ffmpeg(folder, 'prores_ks', profile, alpha, False)
        for profile, alpha in [(2, 0), (4, 0), (4, 8), (4, 16)]:
            from_ffmpeg(folder, 'prores_ks', profile, alpha, True)
        for order in (0, 1, 2):
            for depth, chroma, alpha in [(8, 2, 0), (10, 2, 16), (10, 3, 8), (10, 3, 16), (12, 3, 0)]:
                for q in (1, 8, 224):
                    from_rust(folder, depth, chroma, alpha, order, q)
        print('Exact comparisons for 40 ffmpeg and 45 OMVA frames')
