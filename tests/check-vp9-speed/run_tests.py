"""Linux. Build in scratch, download the corpus in v/ and run this script there."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import json
import subprocess
import sys

command=['prlimit','--as=1500000000','--','./compare']
def single_packet(path):
    # A damaged WebM can yield a packet to ffprobe but an empty remux.
    info=subprocess.check_output(['ffprobe','-v','quiet','-show_packets','-show_data','-of','json',path])
    packet,=json.loads(info)['packets']
    raw=b''.join(bytes.fromhex(line[10:49]) for line in packet['data'].splitlines() if line)
    assert len(raw)==int(packet['size'])
    header=b'DKIF\0\0\x20\0VP90'+bytes(20)
    return header+len(raw).to_bytes(4,'little')+bytes(8)+raw

def test(path):
    with path.open('rb',buffering=0) as f:
        header=f.read(32)
        f.seek(0)
        if header.startswith(b'DKIF'):
            if header[8:12]!=b'VP90' and path.name.startswith('invalid-'):
                print(path.name,'unreadable IVF header',flush=True)
                return
            result=subprocess.run(command,stdin=f,capture_output=True)
        elif path.name.startswith(('invalid-vp90-01','invalid-crbug-629481','invalid-crbug-667044')):
            result=subprocess.run(command,input=single_packet(path),capture_output=True)
        else:
            with subprocess.Popen(['ffmpeg','-loglevel','quiet','-i',path,'-map','0:v:0',
                                   '-c:v','copy','-copyinkf','-f','ivf','pipe:1'],stdout=subprocess.PIPE) as remux:
                result=subprocess.run(command,stdin=remux.stdout,capture_output=True)
                remux.stdout.close()
                assert remux.wait()==0 or result.stdout.startswith(b'reject '),path
        print(path.name,(result.stdout+result.stderr).decode().strip(),flush=True)
        result.check_returncode()
        assert not result.stdout.startswith(b'end 0 '),path

with ThreadPoolExecutor(max_workers=3) as pool:
    paths=[Path(x) for x in sys.argv[1:]] or list(Path('v').iterdir())
    list(pool.map(test,sorted(paths,key=lambda p:p.stat().st_size)))
