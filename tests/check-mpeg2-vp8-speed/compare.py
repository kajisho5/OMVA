"""Run from scratch after build.sh and download.py."""
from pathlib import Path
import subprocess,gzip

def run(p):
    with gzip.open(p) as src:
        data=src.read(64<<20)
        assert len(data)<64<<20
    result=subprocess.run(['./compare'],input=data,capture_output=True,timeout=400)
    print(p.relative_to('iso-video'),result.stdout.decode().strip() or result.stderr.decode(),flush=True)
    assert result.returncode==0

files=sorted(Path('iso-video').rglob('*.gz'))
assert len(files)==57
for p in files:
    run(p)
bad=subprocess.check_output(['./compare','damage'],input=b'',timeout=120).splitlines()
assert len(bad)==2048 and all(x.startswith(b'reject 0 0 ') for x in bad)
print('damaged',len(bad))
