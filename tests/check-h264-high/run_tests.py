"""The High profiles, judged by ffmpeg. H264_HIGH names another program than the example of this tree."""
from pathlib import Path
import os
import struct
import subprocess
import tempfile

program = Path(os.environ.get('H264_HIGH', Path(__file__).parents[2] / 'target/release/examples/h264_high_decode')).resolve()
ff = ['ffmpeg', '-v', 'error', '-nostdin', '-threads', '1']
def call(*args, data=None):
    return subprocess.run(args, input=data, capture_output=True, timeout=25, check=True).stdout

def signal(w, h, grid, depth):
    sx = 1 if grid == '444' else 2
    sy = 2 if grid == '420' else 1
    samples = [(x*7+y*11+t*13+c*63 + 128*((x+3*t)//8%2)) % (1<<depth)
               for t in range(7) for c in range(3)
               for y in range(h if not c else h//sy) for x in range(w if not c else w//sx)]
    if depth == 8:
        return bytes(samples)
    return struct.pack('<' + str(len(samples)) + 'H', *samples)

def run(d):
    src, dst = d/'signal.264', d/'out.yuv'
    def decode(data):
        src.write_bytes(data)
        dst.unlink(missing_ok=True)
        p = subprocess.run([program,src,dst],capture_output=True,timeout=10)
        if p.returncode:
            assert p.returncode == 1 and b'PErr' in p.stderr and b'panicked' not in p.stderr, p.stderr
            if len(data)>100: print(p.stderr.decode().strip())
            return None
        return dst.read_bytes()

    exact = accepted = differing = refused = checked = 0
    for grid, w, h in [('420',50,38),('422',66,37),('444',63,49)]:
        for depth in [8,10]:
            pix = 'yuv'+grid+'p'+('10le' if depth==10 else '')
            raw = signal(w,h,grid,depth)
            for qp in [0,13,37]:
                for cabac in [0,1]:
                    label = (pix,w,h,qp,cabac)
                    stream = call(*ff,'-f','rawvideo','-s',f'{w}x{h}','-pix_fmt',pix,'-i','-',
                                  '-c:v','libx264','-qp',str(qp),'-x264-params',
                                  f'threads=1:slices=2:cabac={cabac}:bframes=2:keyint=5',
                                  '-f','h264','-',data=raw)
                    ref = call(*ff,'-f','h264','-i','-','-pix_fmt',pix,'-f','rawvideo','-',data=stream)
                    assert len(ref)==len(raw) and (qp or raw==ref)
                    got=decode(stream)
                    if got is None:
                        print('refused',label)
                        refused+=1
                    elif got!=ref:
                        print('difference',label,len(got),len(ref))
                        differing+=1
                    else:
                        accepted+=1
                        exact+=int(qp==0)
                        if not checked and depth==10 and not qp:
                            f = len(ref)//7
                            y = w*h*2
                            for bad in [got[1:]+got[:1], got[:-2], got[f:]+got[:f],
                                        got[:y]+got[y:y+f-y][::-1]+got[f:],
                                        bytes(b^1 for b in got),
                                        b''.join(got[i:i+2][::-1] for i in range(0,len(got),2))]:
                                assert bad!=ref
                                checked+=1
    print('same, lossless, rejected, different, faults:',accepted,exact,refused,differing,checked)
    assert stream[:5]==bytes.fromhex('0000000167')
    # forbidden_zero_bit in the first SPS plus a different two-byte suffix.
    damaged=[stream[:4]+b'\xe7'+stream[5:25]+i.to_bytes(2,'big') for i in range(2048)]
    assert len(set(damaged))==2048
    refused_bad=sum(decode(x) is None for x in damaged)
    print('damaged rejections',refused_bad)
    assert refused_bad==2048 and checked==6 and not differing and exact

with tempfile.TemporaryDirectory() as folder:
    run(Path(folder))
