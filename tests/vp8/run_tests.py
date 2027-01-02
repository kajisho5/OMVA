"""Cross-check 8-bit 4:2:0 VP8 decoding in display order."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess

ROOT = Path(__file__).resolve().parents[2]
DECODER = ROOT/'target'/'release'/'examples'/'vp8_decode'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=90)


def check(d, w, h, version, partitions, gop, extra):
    path = d/'in.ivf'
    frames = 24
    run(*FF, '-f', 'lavfi', '-i', f'testsrc2=s={w}x{h}:r=25',
        '-frames:v', str(frames), '-pix_fmt', 'yuv420p', '-c:v', 'libvpx',
        '-threads', '1', '-deadline', 'good', '-b:v', '240k', '-slices', str(partitions),
        '-g', str(gop), '-profile:v', str(version), *extra, path)
    run(*FF, '-c:v', 'vp8', '-i', path, '-fps_mode', 'passthrough', '-f', 'rawvideo', d/'ref')
    run(DECODER, path, d/'out')
    a, b = (d/'out').read_bytes(), (d/'ref').read_bytes()
    size = w*h*3//2
    assert len(a) == len(b) == frames*size, (len(a),len(b))
    if a != b:
        i = next(i for i in range(len(a)) if a[i] != b[i])
        raise AssertionError((version,partitions,w,h,i//size,i%size,a[i],b[i]))


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--example', 'vp8_decode')
    with TemporaryDirectory() as tmp:
        for v in range(4):
            for n in (1,2,4,8):
                check(Path(tmp),174,98,v,n,15,[])
            check(Path(tmp),32,18,v,1,1,[])
            check(Path(tmp),320,180,v,2,30,['-error-resilient','1'])
    print('24 generated streams, 576 displayed pictures matched')
