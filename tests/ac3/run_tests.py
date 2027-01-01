"""Cross-decode generated AC-3 and E-AC-3 elementary streams."""
from pathlib import Path
from tempfile import TemporaryDirectory
import math
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target'/'release'/'examples'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=110)


def pcm(path):
    return [x for x, in struct.iter_unpack('<h', path.read_bytes())]


def verify(d, stream, own):
    out = d/'out.pcm'
    out.unlink(missing_ok=True)
    run(BIN/'ac3_decode', stream, out)
    run(*FF, '-i', stream, '-f', 's16le', d/'ff.pcm')
    a, b = pcm(out), pcm(d/'ff.pcm')
    assert a and len(a) == len(b)
    error = [abs(x-y) for x, y in zip(a,b)]
    # Table 6.33 has five decimal places. §6.3.4 also permits independent
    # random sequences for zero-bit mantissas when the encoder enables dither.
    if own:
        assert max(error) <= 1, max(error)
    else:
        assert max(error) <= 160 and sum(v*v for v in error) < 25*len(a), max(error)
    return a


def external(d, rate, count, codec):
    src = '|'.join(f'0.12*sin(2*PI*{i*113}*t)+0.012*sin(2*PI*{i*2381}*t)'
                   for i in range(1,count+1))
    stream = d/('test.'+codec)
    run(*FF, '-f', 'lavfi', '-i', f'aevalsrc={src}:s={rate}:d=0.32',
        '-b:a', '448k', '-c:a', codec, stream)
    if count == 6 and codec == 'ac3':
        # In these three streams ffmpeg 9.1 places the end of block 1
        # past the first CRC region in frame 0, contrary to §4.5(1).
        out = d/'bad.pcm'
        out.unlink(missing_ok=True)
        r = subprocess.run([BIN/'ac3_decode', stream, out], capture_output=True, timeout=10)
        assert r.returncode and b'frame 0: AC-3: block 1 extends beyond crc1 boundary' in r.stderr
        run(*FF, '-f', 'lavfi', '-i', f'sine=frequency=600:sample_rate={rate}',
            '-ac', '6', '-frames:a', '6', '-b:a', '192k', '-c:a', codec, stream)
    verify(d, stream, False)


def internal(d, rate, count):
    samples = [round(12000*math.sin(2*math.pi*(60 if c==3 else 113*(c+1))*n/rate))
               for n in range(6*1536) for c in range(count)]
    src = d/'in.pcm'
    src.write_bytes(struct.pack(f'<{len(samples)}h', *samples))
    stream = d/'own.ac3'
    stream.unlink(missing_ok=True)
    run(BIN/'ac3_encode', str(rate), str(count), '448' if count==6 else '192', src, stream)
    decoded = verify(d, stream, True)
    assert len(samples) == len(decoded)
    for c in range(count):
        pairs = zip(decoded[256*count+c::count], samples[c::count])
        assert sum((a-b)**2 for a,b in pairs) < 250**2*(6*1536-256)


if __name__ == '__main__':
    run('cargo','build','--release','--example','ac3_decode','--example','ac3_encode')
    with TemporaryDirectory() as tmp:
        for rate in (32000,44100,48000):
            for count in (1,2,6):
                for codec in ('ac3','eac3'):
                    external(Path(tmp), rate, count, codec)
                internal(Path(tmp), rate, count)
    print('18 external and 9 OMVA streams compared, 3 invalid boundaries rejected')
