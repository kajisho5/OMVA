"""Pass the release examples directory of the PR under test."""
import struct,sys,subprocess,tempfile
from pathlib import Path

codec='hevc'
bin_dir=Path(sys.argv[1]).resolve()
def call(*args):
    r=subprocess.run(args,capture_output=True,timeout=90)
    assert not r.returncode,(args,r.stderr[:300])
    return r.stdout

def check(folder):
    checked=0
    faults=0
    for w,h,n in [(68,50,9),(98,70,10),(32,32,259)]:
        for depth in (8,10):
            values=[(x*11+y*7+50*c+3*t+(127 if (x-7*t)%23<5 else 0))%(1<<depth)
                    for t in range(n) for c in range(3)
                    for y in range((h+1)//2 if c else h)
                    for x in range((w+1)//2 if c else w)]
            raw=bytes(values) if depth==8 else struct.pack('<'+str(len(values))+'H',*values)
            path=folder/'source'
            path.write_bytes(raw)
            for q in (None,20,49):
                name=f'{w}-{h}-{n}-{depth}-{q}'
                bitstream=folder/(name+'.hevc')
                args=[bin_dir/(codec+'_encode'),str(w),str(h),str(depth),'1',path,bitstream]
                if q is not None:args.extend(['--temporal',str(q)])
                call(*args)
                own=folder/(name+'.raw')
                call(bin_dir/(codec+'_decode'),bitstream,own)
                reference=call('ffmpeg','-v','error','-xerror','-threads','1','-i',bitstream,
                               '-pix_fmt','yuv420p' if depth==8 else 'yuv420p10le','-fps_mode','passthrough','-f','rawvideo','-')
                got=own.read_bytes()
                if got!=reference:
                    i=next((j for j,(a,b) in enumerate(zip(got,reference)) if a!=b),min(len(got),len(reference)))
                    raise AssertionError((name,i,len(got),len(reference)))
                assert len(got)==len(raw) and (q is not None or got==raw),name
                print(name,len(got),flush=True)
                checked+=n
                if depth==10 and q is None and faults==0:
                    f=len(raw)//n
                    end=2*w*h
                    chroma=(f-end)//2
                    for bad in [got[:-2],got[f:]+got[:f],got[:end]+got[end+chroma:f]+got[end:end+chroma]+got[f:],
                                bytes(v^1 for v in got),b''.join(got[i:i+2][::-1] for i in range(0,len(got),2)),
                                got[2:]+got[:2]]:
                        assert bad!=raw
                        faults+=1
    # Distinct truncations of a single 64x48 10-bit frame must fail before output.
    source=folder/'partial'
    output=folder/'out'
    for i in range(2048):
        source.write_bytes(bytes(9216-i-1))
        p=subprocess.run([bin_dir/(codec+'_encode'),'64','48','10','1',source,output,'--temporal','20'],
                         capture_output=True,timeout=10)
        assert p.returncode==1 and b'panicked' not in p.stderr and not output.exists(),i
    print(checked,'frames,',faults,'errors detected, 2048 truncations refused')

with tempfile.TemporaryDirectory() as d:
    check(Path(d))
