"""Compare reconstructed MPEG-2 pictures in display order."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/'tests'))
from movies import BT601, BT709, RATE, SIZE, check, check_refused, check_sizes, decoded, program, shown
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


def changed(d, make, check_picture):
    """Streams of ffmpeg with other headers."""
    # New matrices in the first B picture hold for the pictures behind it too, and nothing
    # refers to that picture. 0x10 is the picture header, and B pictures are of the kind 3.
    data = make('matrices.m2v', '-bf', '2', '-sc_threshold', '1000000000', '-flags', '+cgop').read_bytes()
    parts = data.split(b'\0\0\1')
    first = next(i for i, part in enumerate(parts) if part[:1] == b'\0' and part[2] >> 3 & 7 == 3)
    # The first number of the matrix for I macroblocks has to be 8 (§6.3.11).
    matrix = bytes(range(21, 84))
    bits = '0011' + ''.join('1' + ''.join(f'{v:08b}' for v in [8, *matrix]) for _ in range(2)) + '00'
    bits += '0'*(-len(bits) % 8)
    parts.insert(first + 2, b'\xb5' + int(bits, 2).to_bytes(len(bits)//8, 'big'))
    (d/'matrices.m2v').write_bytes(b'\0\0\1'.join(parts))
    run(*FF, '-fflags', '+genpts', '-r', str(RATE), '-i', d/'matrices.m2v', '-c', 'copy', d/'matrices.ts')
    pictures = decoded(d/'matrices.ts', 'yuv420p')
    assert pictures != decoded(d/'closed.mp4', 'yuv420p')
    for number in range(12):
        check_picture(d/'matrices.ts', number, pictures)

    # A cut in front of a group: its first B pictures can be decoded if they do not refer to
    # what was there, and there is nothing to show if they do.
    for name, options in (('without', ['-flags', '+cgop', '-sc_threshold', '1000000000']), ('with', [])):
        data = bytearray(make(f'{name}.m2v', '-bf', '2', *options).read_bytes())
        at = data.index(b'\0\0\1\xb8', data.index(b'\0\0\1\xb8') + 1)
        data[at + 7] = data[at + 7] & 0x9f | 0x20
        (d/f'{name}.m2v').write_bytes(data)
        run(*FF, '-fflags', '+genpts', '-r', str(RATE), '-i', d/f'{name}.m2v', '-c', 'copy', d/f'{name}.ts')
    check({d/'without.ts': 8}, 'mpeg2video', d, BT709)
    check_refused(d/'with.ts', 'unsupported_format', d, 'convert')
    # The same group, which says now that it is closed: that is not true, so the file is wrong.
    data = bytearray((d/'with.m2v').read_bytes())
    at = data.index(b'\0\0\1\xb8', data.index(b'\0\0\1\xb8') + 1)
    data[at + 7] = data[at + 7] & 0x9f | 0x40
    (d/'with.m2v').write_bytes(data)
    run(*FF, '-fflags', '+genpts', '-r', str(RATE), '-i', d/'with.m2v', '-c', 'copy', d/'wrong.ts')
    check_refused(d/'wrong.ts', 'invalid_bitstream', d, 'convert')

    # Only the file states the colours: the extension that did it has a reserved number now.
    flags = ('-vf', 'setparams=color_primaries=smpte170m:color_trc=smpte170m:colorspace=smpte170m')
    for name in ('colours.mov', 'colours.mp4'):
        data = bytearray(make(name, *flags).read_bytes())
        assert b'colr' in data and data.count(b'\0\0\1\xb5\x2b') > 1
        (d/name).write_bytes(data.replace(b'\0\0\1\xb5\x2b', b'\0\0\1\xb5\xeb'))
        check({d/name: 8}, 'mpeg2video', d, BT601)
    # Only the stream states them: a transport stream has no place for colours.
    check({make('colours.ts', *flags): 8}, 'mpeg2video', d, BT601)


def programs(d):
    """frame, black and convert on movies with MPEG-2."""
    w, h = SIZE
    moving = f'testsrc2=size={w}x{h}:rate={RATE}:duration=2'

    def make(name, *options, source=moving, pix='yuv420p'):
        run(*FF, '-f', 'lavfi', '-i', source, '-pix_fmt', pix, '-c:v', 'mpeg2video', '-q:v', '2', '-g', '12', *options, d/name)
        return d/name

    def copy(source, name, *front):
        run(*FF, *front, '-i', source, '-c', 'copy', d/name)
        return d/name

    # B pictures in front of a later I picture refer to the group before it.
    open_group = make('open.ts', '-bf', '2')
    movies = {open_group: 8, make('plain.mov'): 8, make('closed.mp4', '-bf', '2', '-flags', '+cgop', '-sc_threshold', '1000000000'): 8,
              copy(open_group, 'copied.mkv'): 8, copy(open_group, 'copied.mov'): 8, copy(open_group, 'copied.mp4'): 8}
    # An edit list hides what stands in front of 0.9 s.
    movies[copy(d/'copied.mp4', 'hidden.mp4', '-ss', '0.9')] = 8
    check(movies, 'mpeg2video', d, BT709)
    check({make('stated.mkv', '-bf', '2', '-color_primaries', 'smpte170m', '-color_trc', 'smpte170m', '-colorspace', 'smpte170m'): 8},
          'mpeg2video', d, BT601)
    def check_picture(path, number, pictures):
        size = w*h*3//2
        program('frame', path, '--time', f'{(number + .5)/RATE:.6f}', '--output', d/'frame.png', '--overwrite')
        assert decoded(d/'frame.png', 'rgb24') == shown(pictures[number*size:][:size], 8, BT709), (path.name, number)

    dark = make('dark.mov', '-bf', '2', source=f'color=black:size={w}x{h}:rate={RATE}:duration=2')
    spans = program('black', dark)['segments']
    assert [(float(s['start']), float(s['end'])) for s in spans] == [(0, 2)], spans
    # Two fields of different moments: frame gives both and says so, and no movie is made of them.
    fields = make('fields.mov', '-bf', '2', '-flags', '+ildct+ilme')
    report = program('frame', fields, '--time', '0.45', '--output', d/'frame.png', '--overwrite')['frame']
    size = w*h*3//2
    assert report['is_interlaced'] and decoded(d/'frame.png', 'rgb24') == shown(decoded(fields, 'yuv420p')[13*size:14*size], 8, BT709, True)
    program('black', fields)
    check_refused(fields, 'interlaced_not_supported', d, 'convert')
    changed(d, make, check_picture)
    rich = make('rich.mov', pix='yuv422p')
    program('black', rich)
    check_refused(rich, 'unsupported_chroma_format', d, 'frame', 'convert')
    old = d/'old.mkv'
    run(*FF, '-f', 'lavfi', '-i', moving, '-c:v', 'mpeg1video', old)
    check_refused(old, 'unsupported_codec', d, 'frame', 'black', 'convert')
    check_sizes(d/'copied.mkv', make('large.mkv', source='testsrc2=size=192x112:rate=30:duration=1'), d)


if __name__ == '__main__':
    run('cargo','build','--release','--bins','--example','mpeg2_decode','--example','mpeg2_encode')
    with TemporaryDirectory() as tmp:
        for fmt in (420,422):
            for q in (1,4,9,31):
                internal(Path(tmp), fmt, q)
            for b in (0,2):
                for alt in (False,True):
                    external(Path(tmp), fmt, b, alt)
        programs(Path(tmp))
    print('96 external and 96 OMVA frames matched')
