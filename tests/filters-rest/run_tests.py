"""Exercise all Rust formula checks and verify installed filter names."""
import subprocess
names = """bitplanenoise colormap convolve deconvolve xcorrelate dblur varblur fftfilt field
fieldhint find_rect cover_rect framepack framestep il limitdiff mestimate multiply phase
random readeia608 readvitc repeatfields shuffleframes shufflepixels showpalette tblend
tinterlace tpad select trim setpts removelogo thumbnail segment aderivative aintegral
aeval afireqsrc ainterleave amultiply apad apsyclip asetrate aselect atrim acue
spectrumsynth hdcd""".split()
assert len(set(names))==49
for name in names:
    help_text = subprocess.check_output(['ffmpeg','-hide_banner','-h','filter='+name],
                                        stderr=subprocess.STDOUT,timeout=10)
    assert ('Filter '+name+'\n').encode() in help_text, name
subprocess.run(['cargo','test','--lib','filters_rest::'],check=True)

# Offset precedes scaling, so 0.2 * (1.0 + 0.25) * 0.25 = 0.0625.
import struct
signal = struct.pack('<f',0.2)*192+struct.pack('<f',1.0)*192
graph = ('[0:v]split=2[x][y];[x]trim=end_frame=1[a];'
         '[y]trim=start_frame=1,setpts=PTS-STARTPTS[b];[a][b]multiply=scale=0.25:offset=0.25')
out = subprocess.check_output(['ffmpeg','-v','error','-f','rawvideo','-pix_fmt','gbrpf32le',
                               '-s','8x8','-i','-','-filter_complex',graph,'-frames:v','1',
                               '-f','rawvideo','-'],input=signal,timeout=15)
assert out==struct.pack('<f',0.0625)*192
