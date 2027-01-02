"""Check the public JSON, raw streaming interface and deterministic failures."""
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
EXAMPLE = ROOT / 'target/release/examples' / ('filters_video.exe' if os.name == 'nt' else 'filters_video')


def run(*args, raw=b'', ok=True):
    result = subprocess.run([EXAMPLE, *args], input=raw, capture_output=True, timeout=60)
    assert (result.returncode == 0) == ok, (args, result.stderr[:500])
    return result.stdout if ok else result.stderr


def main():
    subprocess.run(['cargo', 'build', '--release', '--example', 'filters_video'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'test', '--lib', 'filters::'], cwd=ROOT, check=True)
    raw = run('catalog')
    assert raw == run('catalog')
    specs = json.loads(raw)
    names = [s['name'] for s in specs]
    assert names == sorted(set(names))
    assert {'brightness', 'overlay', 'reverse', 'deinterlace', 'interpolate', 'zoom', 'dilate',
            'guided', 'waveform', 'bars75'} <= set(names)
    for s in specs:
        assert s['description'] and 0 <= s['frames'] <= 5
        for arg in s['args']:
            assert {'name', 'type', 'default', 'range', 'unit'} <= arg.keys()
            if arg['type'] in ('integer', 'real'):
                assert arg['range'][0] <= arg['default'] <= arg['range'][1]
            if arg['type'] == 'choice':
                assert arg['default'] in arg['range']
        data = bytes(range(256)) * 2
        picture = data[:17*13+2*9*7]
        run('raw', '17', '13', '8', '420', s['name'], raw=picture*max(s['frames'], 1))
    params = ('raw', '17', '13', '8', 'rgb')
    pictures = [bytes([v])*(17*13*3) for v in [13, 82, 115, 5]]
    data = b''.join(pictures)
    assert run(*params, 'reverse', 'loop', 'count=2', raw=data) == b''.join(pictures[::-1])*2
    assert run(*params, 'pulldown', 'inverse_pulldown', raw=data) == data
    assert run(*params, 'separate', 'weave', raw=data) == data
    assert run(*params, 'exposure', 'stops=1', raw=data) == bytes(v*2 for v in data)
    assert b'brightness' in run(*params, 'brightnes', ok=False)
    assert b'offset' in run(*params, 'brightness', 'ofset=0.1', ok=False)
    assert b'32' in run(*params, 'exposure', 'stops=33', ok=False)
    run(*params, 'reverse', raw=data[:-1], ok=False)
    print(len(specs), 'video filters passed')


if __name__ == '__main__':
    main()
