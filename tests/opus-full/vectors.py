"""RFC 8251 stereo and mono comparison. See docs/tasks/opus-full-progress.md."""
import hashlib
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile


def verify(exe, compare, folder, rfc, tmp, mono):
    digests = re.findall(r'([a-f0-9]{40})  (testvector\d\dm?\.(?:dec|bit))',rfc.read_text())
    assert len(set(digests))==36
    for digest,file in digests:
        assert hashlib.sha1((folder/file).read_bytes()).hexdigest()==digest,file
    passed = 0
    for stream in sorted(folder.glob('testvector??.bit')):
        out=tmp/(stream.stem+'.pcm')
        p=subprocess.run([exe,*(['--mono'] if mono else []),stream,out],capture_output=True,timeout=90)
        if p.returncode:
            assert p.returncode==1 and b'panicked' not in p.stderr
            print(stream.stem,p.stderr.decode().strip(),flush=True)
            continue
        ok=False
        for suffix in ('.dec','m.dec'):
            ref=folder/(stream.stem+suffix)
            assert out.stat().st_size*(2 if mono else 1)==ref.stat().st_size
            r=subprocess.run([compare,*([] if mono else ['-s']),'-r','48000',ref,out],capture_output=True,timeout=120)
            result=(r.stdout+r.stderr).decode()
            assert 'Test vector PASSES' in result or 'Test vector FAILS' in result,result
            ok |= r.returncode==0 and 'Test vector PASSES' in result
            print(ref.name,result.strip(),flush=True)
        passed+=int(ok)
    print('mono' if mono else 'stereo', 'passed',passed,'of 12')
    return passed


def damaged(exe,tmp):
    rng=random.Random(110)
    src=tmp/'bad'
    for i in range(2048):
        # RFC 6716 §3.2.5. Code 3, zero frame count or 49 frames.
        packet=bytes([rng.randrange(64)*4+3,rng.choice([0,49])])+rng.randbytes(i%256)
        src.write_bytes(len(packet).to_bytes(4,'big')+packet)
        r=subprocess.run([exe,'--packets',src,tmp/str(i)],capture_output=True,timeout=5)
        assert r.returncode==1 and b'frame count' in r.stderr and (tmp/str(i)).stat().st_size==0
    print('Rejected 2048 malformed packets')


if __name__=='__main__':
    exe,compare,folder,rfc=map(Path,sys.argv[1:])
    with tempfile.TemporaryDirectory() as tmp:
        damaged(exe,Path(tmp))
    counts = []
    for mono in (False,True):
        with tempfile.TemporaryDirectory() as tmp:
            counts.append(verify(exe,compare,folder,rfc,Path(tmp),mono))
    sys.exit(int(counts!=[12,12]))
