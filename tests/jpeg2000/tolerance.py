"""T.803 (02/2024) Tables C.6–C.8. Pass the ISO 15444-4 Ed.4 electronic insert ZIP."""
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

BIN = Path(__file__).resolve().parents[2]/'target/release/examples/jpeg2000_decode'
LIMITS = {
    'p0_04': [(5,.776),(4,.626),(6,1.070)],
    'p0_05': [(2,.319),(2,.323),(2,.317),(0,0)],
    'p0_06': [(635,11287),(403,6124),(378,3968),(0,0)],
    'p1_02': [(5,.765),(4,.616),(6,1.051)],
    'p1_03': [(2,.311),(2,.280),(1,.267),(0,0)],
    'p1_04': [(624,3080)],
    'hifi_p1_02': [(43,80),(33,62),(38,72)],
    'ds1_ht_04_b9': [(624,3080)],
}


def read(data, step, order):
    if step==1:
        return data
    return (int.from_bytes(data[i:i+step],order) for i in range(0,len(data),step))


def check(archive,name,limits,work):
    def member(filename):
        path, = [p for p in archive.namelist() if p.endswith('/'+filename)]
        return archive.read(path)
    src,out=work/'src',work/name
    src.write_bytes(member(name+'.j2k'))
    report=subprocess.check_output([BIN,src,out],timeout=60).split()
    depth,n=map(int,report[2:])
    assert n==len(limits)
    step=(depth+7)//8
    raw=out.read_bytes()
    ref={'ds1_ht_04_b9':'c1p1_04','hifi_p1_02':'hifi_02'}.get(name,'c1'+name)
    for i,(maximum,mse) in enumerate(limits):
        header,data=member(f'{ref}-{i}.pgx').split(b'\n',1)
        bits,w,h=map(int,header.split()[-3:])
        assert bits==depth and len(data)==step*w*h
        plane,raw=raw[:len(data)],raw[len(data):]
        assert len(plane)==len(data)
        peak=total=0
        for a,b in zip(read(plane,step,'little'),read(data,step,'big' if b'ML' in header else 'little')):
            peak=max(peak,abs(a-b))
            total+=(a-b)**2
        print(name,i,peak,total/(w*h),flush=True)
        assert peak<=maximum and total<=mse*w*h,(name,i,peak,total/(w*h))
    assert not raw


if __name__=='__main__':
    with zipfile.ZipFile(sys.argv[1]) as z,tempfile.TemporaryDirectory() as d:
        for name,limits in LIMITS.items():
            check(z,name,limits,Path(d))
