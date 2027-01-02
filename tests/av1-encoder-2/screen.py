"""Exercise distinct two-colour neighbours and cropped edges, including 10-bit literals."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

def run(*args):
    p=subprocess.run(args,timeout=90,capture_output=True)
    assert not p.returncode,(args,p.stderr[:200])
    return p.stdout

def signal(w,h,depth,flat):
    samples=[]
    scale=1<<(depth-8)
    for t in range(5):
        for y in range(h):
            for x in range(w):
                # Nearby pairs can share neither, one, or both entries.
                a=(x//16%3)*28+12
                b=(y//16%3)*25+170
                samples.append((a if (x+3*y+t)%11<4 else b)*scale)
        for c in range(2):
            for y in range((h+1)//2):
                for x in range((w+1)//2):
                    samples.append(128*scale if flat else (x+5*y+t+71*c)%(1<<depth))
    return bytes(samples) if depth==8 else struct.pack('<'+str(len(samples))+'H',*samples)

def check(d,encoder,decoder):
    for w,h in [(8,8),(64,80),(136,144),(81,67),(99,70)]:
        for depth in [8,10]:
            for q in [1,10,80]:
                name=f'{w}-{h}-{depth}-{q}'
                exact=q==1 and not (w%8 or h%8)
                data=signal(w,h,depth,exact)
                raw=d/'src'
                raw.write_bytes(data)
                bit=d/(name+'.ivf')
                own=d/(name+'.out')
                run(encoder,str(w),str(h),str(depth),'1',raw,bit,'--screen',str(q))
                expected=run('ffmpeg','-v','error','-xerror','-threads','1','-i',bit,
                             '-pix_fmt','yuv420p' if depth==8 else 'yuv420p10le','-f','rawvideo','-')
                run(decoder,bit,own)
                assert len(data)==len(expected) and own.read_bytes()==expected,name
                if exact:
                    assert data==expected,(name,sum(x!=y for x,y in zip(data,expected)))
                print(name,len(expected),flush=True)
with tempfile.TemporaryDirectory() as folder:
    check(Path(folder),*sys.argv[1:])
