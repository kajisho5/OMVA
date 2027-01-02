"""Check the actual presented samples after an ISO round trip, including joins."""
import concurrent.futures
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import wave

import numpy as np
from generate import recipe
from survey import BIN


def compare(i):
    ext,v,a,w,h,hz,pts,delay,angle,multi,sub=recipe(i)
    src=Path(sys.argv[1])/f'{i}.{ext}'
    with tempfile.TemporaryDirectory() as tmp:
        work=Path(tmp)

        def run(name,*args):
            r=subprocess.run([BIN/name,*args],capture_output=True,timeout=30)
            if r.returncode:
                raise ValueError(r.stderr[:200])
            return json.loads(r.stdout)

        def pcm(path):
            wavefile=work/(path.name+'.wav')
            report=run('decode',path,'--output',wavefile)['decode']
            with wave.open(str(wavefile)) as f:
                return round(report['start_time']*48000),f.readframes(f.getnframes())

        start,original=pcm(src)
        for name,args in [('extract',[]),('remux',[]),('join',[src]),('cut',['--start',str(pts[2]/hz)])]:
            dest=work/(name+('.m4a' if name=='extract' else '.mp4'))
            report=run(name,src,*args,'--output',dest)
            offset,samples=pcm(dest)
            expected=original
            position=start
            if name=='join':
                frames=round(report['inputs'][1]['offset']*48000)
                expected=original+bytes(max(0,2*frames-len(original)))+original
            if name=='cut':
                skip=round(report['cut']['actual_start']*48000)
                expected=original[2*max(0,skip-start):]
                position=max(0,start-skip)
            if offset!=position or samples!=expected:
                first=last=None
                if len(samples)==len(expected):
                    diff=np.flatnonzero(np.frombuffer(samples,'<i2')!=np.frombuffer(expected,'<i2'))
                    if diff.size:
                        base=frames if name=='join' else 0
                        first,last=int(diff[0])-base,int(diff[-1])-base
                print(i,name,a,start,position,offset,len(expected)//2,len(samples)//2,first,last,flush=True)


if __name__=='__main__':
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        list(pool.map(compare,range(int(sys.argv[2]))))
