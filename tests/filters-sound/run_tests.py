"""Stream known PCM through the catalog and check the full public example."""
from pathlib import Path
import json
import os
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target/release/examples'/('filters_sound.exe' if os.name=='nt' else 'filters_sound')


def run(*args, data=b'', ok=True):
    proc = subprocess.run([BIN, *args], input=data, capture_output=True, timeout=60)
    assert (proc.returncode==0)==ok, (args, proc.stderr[:256])
    return proc.stdout if ok else proc.stderr


def main():
    subprocess.run(['cargo', 'build', '--release', '--example', 'filters_sound'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'test', '--lib', 'filters_sound::'], cwd=ROOT, check=True)
    entries = json.loads(run('catalog'))
    names = [s['name'] for s in entries]
    assert names==sorted(set(names))
    assert {'lowpass','fir','resample','tempo','levels'}<=set(names)
    params = ('raw','48000','2')
    pcm = struct.pack('<dd',0.25,-0.25)*2051
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory)/'side.raw'
        path.write_bytes(pcm)
        for spec in entries:
            assert spec['description'] and spec['inputs'] in (1,2)
            for arg in spec['args']:
                assert {'name','type','range','default','unit'}<=arg.keys()
            aux = ['--side',path] if spec['inputs']==2 else []
            out = run(*params,*aux,spec['name'],data=pcm)
            assert out and len(out)%8==0
        assert run(*params,'--side',path,'mix','left=0.25','right=0.75',data=pcm)==pcm
    assert run(*params,'quantize','bits=16','dither=off','levels',data=pcm)==pcm
    assert run(*params,'split','channel=1',data=pcm)==struct.pack('<d',-0.25)*2051
    assert run(*params,'delay','frames=16','dry=0','wet=1',data=pcm)==bytes(16*16)+pcm
    run(*params,'pitch',data=pcm[:-1],ok=False)
    run(*params,'levels',data=struct.pack('<dd',float('nan'),1.),ok=False)
    assert b'resample' in run(*params,'resampl',ok=False)
    print(len(entries),'audio filters passed')


if __name__=='__main__':
    main()
