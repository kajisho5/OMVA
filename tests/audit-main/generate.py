"""Deterministic small movies. All signals and subtitles are synthetic."""
import concurrent.futures
import random
import struct
import subprocess
import sys
from pathlib import Path


def recipe(i):
    r = random.Random(20270102+i)
    ext, video, audio = r.choice([
        ('mp4','libx264','aac'), ('mov','libx264','pcm_s16le'),
        ('mp4','libx265','aac'), ('mkv','ffv1','flac'),
        ('mkv','libvpx-vp9','flac'), ('avi','mpeg4','pcm_s16le'),
        ('mov','mjpeg','pcm_s16le'), ('mkv','libvpx','libmp3lame'),
        ('mp4','libx264','aac'), ('mp4','libx264','aac'),
        ('mov','libx264','aac'), ('mkv','mpeg2video','pcm_s16le')])
    iso = ext in ('mov','mp4')
    odd = video in ('libx264','ffv1','mjpeg','libvpx-vp9') and r.randrange(3)==0
    w,h = (2*r.randrange(17,44)+int(odd),2*r.randrange(16,38)+int(odd))
    if video=="libx265":
        w,h = max(w,64),max(h,64)
    rate = 25 if video=='mpeg2video' else r.choice([8,10,20,25])
    count = r.randrange(5,19)
    vfr = ext!='avi' and video!='mpeg2video' and r.randrange(3)==0
    pts = [(k+k//3 if vfr else k) for k in range(count)]
    delay = r.choice([0,0,0,40,80,120])
    angle = r.choice([0,0,0,90,180,270]) if iso else 0
    multi = r.randrange(4)==0
    sub = ext!='avi' and r.randrange(5)==0
    return ext,video,audio,w,h,rate,pts,delay,angle,multi,sub


def generate(folder,i):
    ext,video,audio,w,h,rate,pts,delay,angle,multi,sub = recipe(i)
    path = folder/f'{i}.{ext}'
    pcm = folder/f'{i}.pcm'
    subtitle = folder/f'{i}.srt'
    n = (pts[-1]+1)*48000//rate
    # Silence and an exact, zero-mean 1 kHz square wave.
    period = struct.pack('<48h', *([3000+i]*24+[-3000-i]*24))
    pcm.write_bytes(bytes(96*100)+period*(n//48-100))
    args = ['ffmpeg','-v','error','-nostdin','-y','-threads','1','-filter_threads','1',
            '-f','rawvideo','-pixel_format','gray','-video_size',f'{w}x{h}',
            '-framerate',str(rate)]
    if angle:
        args += ['-noautorotate','-display_rotation',str(angle)]
    args += ['-i','pipe:0','-f','s16le','-ar','48000','-ac','1','-i',pcm]
    if sub:
        subtitle.write_text('1\n00:00:00,000 --> 00:00:00,180\nSample\n\n')
        args += ['-i',subtitle]
    args += ['-map','0:v','-map','1:a','-filter:a:0',f'asetpts=PTS+{delay*48}']
    if multi:
        args += ['-map','1:a','-filter:a:1',f'asetpts=PTS+{delay*48},volume=0.5']
    if sub:
        args += ['-map','2:s','-c:s','mov_text' if ext!='mkv' else 'srt']
    if pts[3]!=3:
        args += ['-vf','setpts=N+floor(N/3)']
    fmt = 'yuvj420p' if video=='mjpeg' else ('yuv444p' if w%2 else 'yuv420p')
    args += ['-fps_mode','passthrough','-c:v',video,'-pix_fmt',fmt,'-threads:v','1',
             '-g','4','-c:a',audio,'-threads:a','1']
    if video=='libx265':
        args += ['-preset','ultrafast','-x265-params','pools=none:frame-threads=1:log-level=error']
    if video=='libx264':
        args += ['-preset','veryfast','-bf',str(i%3)]
    if video.startswith('libvpx'):
        args += ['-deadline','realtime','-cpu-used','8']
    if ext in ('mov','mp4'):
        args += ['-use_editlist','1']
    pixels = b''.join((bytes(w) if k<2 else bytes([40+(i+k*19)%145])*(w//2)+bytes([221])*(w-w//2))*h
                      for k in range(len(pts)))
    subprocess.run([*args,path],input=pixels,check=True,timeout=20)
    pcm.unlink()
    if sub:
        subtitle.unlink()
    return path


if __name__=='__main__':
    root=Path(sys.argv[1])
    root.mkdir(parents=True,exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        for i,path in enumerate(pool.map(lambda n: generate(root,n),range(int(sys.argv[2])))):
            if i%128==0:
                print(path,flush=True)
