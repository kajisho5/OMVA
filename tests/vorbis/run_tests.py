"""Compare every sample up to the Ogg granule with FFmpeg 9.1."""
from pathlib import Path
from tempfile import TemporaryDirectory
import math
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[2]
DECODER = ROOT/'target'/'release'/'examples'/'vorbis_decode'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']
# §4.3.9, indices in ffmpeg's interleaved channel layout.
ORDER = {3:[0,2,1],5:[0,2,1,3,4],6:[0,2,1,4,5,3],
         7:[0,2,1,5,6,4,3],8:[0,2,1,6,7,4,5,3]}


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=110)


def check(d, rate, channels, seconds, quality):
    path = d/'in.ogg'
    layout = {1:'mono',2:'stereo',3:'3.0',4:'quad',5:'5.0',6:'5.1',7:'6.1',8:'7.1'}[channels]
    source = '|'.join(f'0.23*sin(2*PI*{311+131*i}*t)+0.04*cos(2*PI*{1771+i}*t)'
                      for i in range(channels))
    run(*FF, '-f', 'lavfi', '-i', f'aevalsrc={source}:s={rate}:d={seconds}:c={layout}',
        '-c:a', 'libvorbis', '-q:a', str(quality), path)
    run(DECODER, path, d/'out')
    # A single audio page can trigger either too much or too little trimming
    # in the demuxer. Retain the complete reference and select the known span.
    run(*FF, '-flags2', '+skip_manual', '-i', path, '-f', 'f32le', d/'ref')
    n = round(rate*seconds)
    raw = path.read_bytes()
    prime = (1 << (raw[56] & 15))//2
    count = n*channels
    offset = prime*channels*4
    got = struct.unpack(f'<{count}f', (d/'out').read_bytes())
    ref = struct.unpack_from(f'<{count}f', (d/'ref').read_bytes(), offset)
    assert all(map(math.isfinite, got))
    assert 0.15 < max(got) < 0.5
    for i,j in enumerate(ORDER.get(channels,range(channels))):
        error = max(abs(a-b) for a,b in zip(got[i::channels], ref[j::channels]))
        assert error < 0.000002, (rate, channels, i, error)
    return path.read_bytes(), (d/'out').read_bytes()


if __name__ == '__main__':
    run('cargo','build','--release','--example','vorbis_decode')
    with TemporaryDirectory() as tmp:
        d = Path(tmp)
        for rate in (8000,16000,44100,48000):
            for channels in (1,2,6):
                check(d,rate,channels,0.54,4)
        for channels in (3,4,5,7,8):
            check(d,48000,channels,0.33,6)
        data, pcm = check(d,44100,2,2.3,2)
        (d/'two.ogg').write_bytes(data+data)
        run(DECODER,d/'two.ogg',d/'out')
        assert (d/'out').read_bytes() == pcm+pcm
        (d/'bad.ogg').write_bytes(data[:-1]+bytes([data[-1]^1]))
        assert subprocess.run([DECODER,d/'bad.ogg',d/'out'],capture_output=True,timeout=10).returncode != 0
        assert (d/'out').read_bytes() == pcm+pcm
        for rate, channels in [(48000,2),(44100,1)]:
            second, _ = check(d,rate,channels,0.33,4)
            (d/'mixed.ogg').write_bytes(data+second)
            result = subprocess.run([DECODER,d/'mixed.ogg',d/'new'],capture_output=True,timeout=10)
            assert result.returncode == 1 and b'changed between links' in result.stderr
            assert not (d/'new').exists()
            assert not list(d.glob('*.tmp'))
    print('20 streams, 1–8 channels, chaining and damaged CRC checked')
