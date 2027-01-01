"""Compare reconstructed MPEG-2 pictures in display order."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target'/'release'/'examples'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=110)


def verify(d, stream, size):
    out = d/'out.yuv'
    out.unlink(missing_ok=True)
    run(BIN/'mpeg2_decode', stream, out)
    run(*FF, '-i', stream, '-fps_mode', 'passthrough', '-f', 'rawvideo', d/'ref.yuv')
    a, b = out.read_bytes(), (d/'ref.yuv').read_bytes()
    assert len(a) == len(b) == size, (len(a), len(b), size)
    if a != b:
        i = next(i for i in range(size) if a[i] != b[i])
        raise AssertionError(f'{stream} byte {i}: {a[i]} vs {b[i]}')
    return a


def external(d, fmt, b, alt):
    flags = ['-alternate_scan', '1', '-intra_vlc', '1', '-non_linear_quant', '1',
             '-qmax', '28', '-flags', '+ildct+ilme'] if alt else []
    stream = d/f'{fmt}-{b}-{alt}.m2v'
    run(*FF, '-f', 'lavfi', '-i', 'testsrc2=size=174x98:r=25', '-pix_fmt', f'yuv{fmt}p',
        '-frames:v', '12', '-c:v', 'mpeg2video', '-bf', str(b), '-g', '7',
        '-q:v', '4', *flags, '-f', 'mpeg2video', stream)
    verify(d, stream, 174*98*12*(3 if fmt == 420 else 4)//2)


def internal(d, fmt, q):
    raw = d/'in.yuv'
    run(*FF, '-f', 'lavfi', '-i', 'testsrc2=size=174x98:r=25', '-pix_fmt', f'yuv{fmt}p',
        '-frames:v', '12', '-f', 'rawvideo', raw)
    stream = d/f'own-{fmt}-{q}.m2v'
    run(BIN/'mpeg2_encode', '174', '98', str(fmt), str(q), raw, stream)
    original = raw.read_bytes()
    decoded = verify(d, stream, len(original))
    assert sum((x-y)**2 for x,y in zip(original,decoded)) < len(decoded)*(3+q)**2


if __name__ == '__main__':
    run('cargo','build','--release','--example','mpeg2_decode','--example','mpeg2_encode')
    with TemporaryDirectory() as tmp:
        for fmt in (420,422):
            for q in (1,4,9,31):
                internal(Path(tmp), fmt, q)
            for b in (0,2):
                for alt in (False,True):
                    external(Path(tmp), fmt, b, alt)
    print('96 external and 96 OMVA frames matched')
