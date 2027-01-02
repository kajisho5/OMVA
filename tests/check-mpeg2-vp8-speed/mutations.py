"""Build six separate faulty copies of the display path in scratch."""
from pathlib import Path
import subprocess,gzip
src=Path('after/src/mpeg2/decode.rs')
original=src.read_text()
first=next(Path('iso-video').rglob('hhi_burst_422_short.bits.gz'))
data=gzip.decompress(first.read_bytes())
for n,change in enumerate(['frame.planes[0][0]^=1','frame.planes[1].pop()','frame.planes[2].reverse()',
                           'frame.source_index+=1','frame.random_access^=true','frame.width+=1']):
    needle='        frame\n    }'
    assert original.count(needle)==1
    try:
        src.write_text(original.replace(needle,'        '+change+';\n'+needle))
        subprocess.run(['rustc','--edition=2021','-C','overflow-checks=yes','compare.rs','-o','mutant'],check=True)
        r=subprocess.run(['./mutant'],input=data,capture_output=True,timeout=30)
        print(n,r.returncode,r.stderr[:140],flush=True)
        assert r.returncode and b'frame ' in r.stderr
    finally:
        src.write_text(original)
