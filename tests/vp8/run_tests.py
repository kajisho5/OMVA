"""Cross-check 8-bit 4:2:0 VP8 decoding in display order."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/'tests'))
from movies import RATE, SIZE, check as check_movies, check_sizes, decoded, program, shown as shown_as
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


def probe(entries, path):
    return subprocess.run(['ffprobe', '-v', 'error', '-show_entries', entries, '-of', 'csv=p=0', path],
                          stdout=subprocess.PIPE, text=True, check=True).stdout.replace(',', ' ').split()


def check_held(path, missing, times, rate):
    """Samples that show nothing, `missing`, and the one behind each of them."""
    (w, h), png = SIZE, path.parent/'frame.png'
    pictures, size = decoded(path, 'yuv420p'), w*h*3//2
    assert len(pictures) == len(times)*size
    for number in [n + more for n in missing for more in (0, 1)]:
        program('frame', path, '--time', f'{(number + .5)/rate:.6f}', '--output', png, '--overwrite')
        at = max(i for i, time in enumerate(times) if time <= number)
        assert decoded(png, 'rgb24') == shown_as(pictures[at*size:][:size], 8), (path.name, number)
    assert program('black', path)['summary']['segment_count'] == 0


def programs(d):
    """frame, black and convert on movies with VP8."""
    w, h = SIZE

    def make(name, source, *options):
        run(*FF, '-f', 'lavfi', '-i', source, '-pix_fmt', 'yuv420p', '-c:v', 'libvpx', '-g', '20',
            '-b:v', '2M', '-qmin', '2', '-qmax', '12', *options, d/name)
        return d/name

    moving = f'testsrc2=size={w}x{h}:rate={RATE}:duration=2'
    # Pictures that are not shown have samples of their own, which later ones refer to.
    for number in '12':
        hidden = make('hidden.webm', moving, '-auto-alt-ref', '1', '-lag-in-frames', '16', '-arnr-maxframes', '5',
                      '-pass', number, '-passlogfile', d/'pass')
    flags = subprocess.run(['ffprobe', '-v', 'error', '-count_packets', '-count_frames', '-show_entries',
                            'stream=nb_read_packets,nb_read_frames', '-of', 'csv=p=0', hidden],
                           stdout=subprocess.PIPE, text=True, check=True).stdout
    shown, samples = map(int, flags.strip().split(','))
    assert shown < samples and shown == 2*RATE, flags
    plain = make('plain.mkv', moving)
    check_movies({plain: 8, hidden: 8}, 'vp8', d)
    # Each sample with a time of its own, also those with nothing to show: the picture in front
    # of them stays.
    run(*FF, '-i', hidden, '-c', 'copy', '-bsf:v', 'setts=ts=N*40', d/'spread.mkv')
    times = [round(float(t)*25) for t in probe('frame=pts_time', d/'spread.mkv')]
    missing = sorted(set(range(samples)) - set(times))
    assert len(missing) == samples - shown and 0 not in missing, times
    check_held(d/'spread.mkv', missing, times, 25)
    # A key frame that is not shown. Decoding cannot begin with it.
    data = bytearray(make('late.ivf', moving).read_bytes())
    at, number = 32, 0
    while number < 20:
        at, number = at + 12 + int.from_bytes(data[at:at + 4], 'little'), number + 1
    assert data[at + 12] & 0x11 == 0x10, 'no key frame that is shown'
    data[at + 12] &= 0xef
    (d/'late.ivf').write_bytes(data)
    run(*FF, '-i', d/'late.ivf', '-c', 'copy', d/'late.mkv')
    check_held(d/'late.mkv', [20], [n for n in range(60) if n != 20], RATE)
    dark = make('dark.webm', f'color=black:size={w}x{h}:rate={RATE}:duration=2')
    spans = program('black', dark)['segments']
    assert [(float(s['start']), float(s['end'])) for s in spans] == [(0, 2)], spans
    check_sizes(plain, make('large.webm', 'testsrc2=size=192x112:rate=30:duration=1'), d)


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--bins', '--example', 'vp8_decode')
    with TemporaryDirectory() as tmp:
        for v in range(4):
            for n in (1,2,4,8):
                check(Path(tmp),174,98,v,n,15,[])
            check(Path(tmp),32,18,v,1,1,[])
            check(Path(tmp),320,180,v,2,30,['-error-resilient','1'])
        programs(Path(tmp))
    print('24 generated streams, 576 displayed pictures matched')
