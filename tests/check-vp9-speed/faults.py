"""Run in the scratch build directory after download and compilation."""
from pathlib import Path
import subprocess
sample=Path('v/vp90-2-09-subpixel-00.ivf')
data=sample.read_bytes()
assert subprocess.check_output(['./compare'],input=data).startswith(b'end ')
# Damage the mandatory first key frame sync code. Retain a distinct invalid packet for each run.
for i in range(2048):
    damaged=bytearray(data[:44+int.from_bytes(data[32:36],'little')])
    damaged[45:47]=i.to_bytes(2,'big')
    r=subprocess.run(['./compare'],input=damaged,capture_output=True,timeout=10)
    assert r.returncode==0 and r.stdout.startswith(b'reject 0 0 0 '),(i,r)
print('2048 equal rejections',flush=True)
s=Path('compare.rs').read_text()
start='(Ok(x),Ok(y))=>{'
assert s.count(start)==1
for change in ['f.planes[0][0]^=1','f.planes[1].pop()','f.planes[2][0]^=2',
               'f.width+=1','f.source_index+=1','f.random_access^=true']:
    mutation='(Ok(x),Ok(mut y))=>{ if let Some(f)=y.iter_mut().next() {'+change+';}'
    Path('mutant.rs').write_text(s.replace(start,mutation))
    subprocess.run(['rustc','--edition=2021','-C','overflow-checks=yes','mutant.rs'],check=True)
    r=subprocess.run(['./mutant'],input=data,capture_output=True,timeout=20)
    print(change,r.returncode,r.stderr[:140],flush=True)
    assert r.returncode and b'Error:' in r.stderr
