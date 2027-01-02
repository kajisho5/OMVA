"""Run from a checkout containing #276. Append strict for the failing D.3 case."""
import subprocess,sys
from pathlib import Path
from tempfile import TemporaryDirectory

rev='5891032d47089300be85dccbc05d95b20f69ead2'
with TemporaryDirectory() as folder:
    root=Path(folder)
    for name in ['math.rs','theora_dirac_h261.rs']+['theora_dirac_h261/h261/'+n+'.rs' for n in ('mod','vlc','read','write')]:
        p=root/name
        p.parent.mkdir(exist_ok=True,parents=True)
        p.write_bytes(subprocess.check_output(['git','show',rev+':src/'+name]))
    (root/'check.rs').write_bytes(Path(__file__).with_name('check.rs').read_bytes())
    source=root/'theora_dirac_h261/h261/mod.rs'
    base=source.read_text()
    for i,(old,new) in enumerate([
        ('',''),('part,1|2','part,1|3'),('part>=2','part>=1'),
        ('4*base+row','2*base+row'),('packet[3]&=!4','packet[3]|=4'),
        ('encoder.encode(n as u8','encoder.encode(3-n as u8'),
        ('full[j] = sub.pixels[i]','full[j] = sub.pixels[i]^2'),
    ]):
        assert not old or base.count(old)==1,old
        source.write_text(base.replace(old,new))
        subprocess.run(['rustc','--edition=2021','-C','overflow-checks=yes','check.rs'],cwd=root,check=True)
        r=subprocess.run([root/'check',*sys.argv[1:]],capture_output=True,timeout=90)
        print(i,r.returncode,r.stdout.decode(),r.stderr.decode()[:220],flush=True)
        assert (r.returncode==0)==(i==0) and (not i or b'assertion' in r.stderr)
