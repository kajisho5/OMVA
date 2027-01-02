"""Compile the pinned ADPCM module alone. Run from a checkout containing #270."""
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

rev = '39d56b0973a49d0a85c2baf879f499b1d8d3df33'
with TemporaryDirectory() as folder:
    root=Path(folder)
    for name in ['adpcm.rs','adpcm/blocks.rs','adpcm/files.rs','adpcm/xa.rs']:
        p=root/name
        p.parent.mkdir(exist_ok=True)
        p.write_bytes(subprocess.check_output(['git','show',rev+':src/'+name]))
    (root/'check.rs').write_bytes(Path(__file__).with_name('check.rs').read_bytes())
    source=root/'adpcm.rs'
    base=source.read_text()
    for i,(old,new) in enumerate([
        ('',''), ('*x*a+*y*b','*y*a+*x*b'),('signed(c) as i64','c as i64'),
        ('*d*scale/256','*d*scale/128'), ('*d).clamp(-32768,32767)','*d).clamp(-32767,32767)'),
        ('if c<8 { change }','if c<7 { change }'),('24576','24575'),
    ]):
        assert not old or base.count(old)==1,old
        source.write_text(base.replace(old,new))
        subprocess.run(['rustc','--edition=2021','-C','overflow-checks=yes','check.rs'],cwd=root,check=True)
        r=subprocess.run([root/'check'],capture_output=True,timeout=15)
        print(i,r.returncode,r.stdout.decode(),r.stderr.decode()[:150],flush=True)
        assert (r.returncode==0)==(i==0) and (not i or b'assertion' in r.stderr)
