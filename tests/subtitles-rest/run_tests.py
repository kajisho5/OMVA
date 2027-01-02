"""Exercise file format checks without the command-line integrations."""
import subprocess
import json
import sys
if len(sys.argv)==1:
    subprocess.run(["cargo","test","--lib","subtitles_rest::"],check=True)
    subprocess.run(["cargo","build","--release","--example","subtitle_roundtrip"],check=True)
exe = sys.argv[1] if len(sys.argv)>1 else 'target/release/examples/subtitle_roundtrip'
for name in 'srt webvtt pjs mpl2 vplayer subviewer1 subviewer aqtitle mpsub realtext jacosub'.split():
    data = subprocess.check_output([exe,name],timeout=10)
    result = subprocess.check_output(['ffprobe','-v','error','-f',name,'-show_entries',
        'packet=pts_time,duration_time','-of','json','-'],input=data,timeout=10)
    packets = json.loads(result)['packets']
    print(name,packets)
    assert sum(p.get('pts_time')=='3661.000000' and p.get('duration_time')=='2.000000'
               for p in packets)==1
