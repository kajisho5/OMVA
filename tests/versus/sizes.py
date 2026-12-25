"""How large movies are at the same quality: OMVA's H.264 encoder against ffmpeg's.

Both encode the same movies in four qualities. The curves of size over quality are
compared with Bjøntegaard's method: how much larger OMVA's files are on average over
the qualities that both reach. No single number is the eye, so three measures of
quality are used: PSNR and SSIM of the luma, and VMAF.

ffmpeg uses libx264 with its default preset and rate control, and a key frame every 2 s
as convert does. Both encoders and the measures give the same result on each run.
"""
import concurrent.futures
import json
import math
import os
import re
import subprocess

WIDTH, HEIGHT, PICTURES = 640, 360, 90
STILL = "trim=end_frame=1,loop=-1:1,setpts=N/30/TB"
MEASURES = ("PSNR", "SSIM", "VMAF")


def cloth(seed, scale, rough):
    """A pattern like clouds or cloth, four times as large as the movie, so that it can
    move by quarters of a sample."""
    return (f"perlin=size={4 * WIDTH + 320}x{4 * HEIGHT + 240}:rate=30:octaves=9:persistence={rough}:xscale={scale}:yscale={scale}:tscale=0"
            f":random_mode=seed:random_seed={seed},{STILL},format=yuv420p")


def painting(name, seed):
    """Areas with sharp borders, each with its own brightness and colour, and a fine
    pattern on all of them."""
    area = "floor((val-40)/14)"
    return (f"{cloth(seed, 2.5, 0.42)},trim=end_frame=1,extractplanes=y,split=3[{name}1][{name}2][{name}3];"
            f"[{name}1]lut=c0='30+mod({area}*67\\,190)'[{name}y];"
            f"[{name}2]lut=c0='128+45*sin({area}*2.1)',scale=iw/2:ih/2:flags=area[{name}u];"
            f"[{name}3]lut=c0='128+45*cos({area}*1.3)',scale=iw/2:ih/2:flags=area[{name}v];"
            f"[{name}y][{name}u][{name}v]mergeplanes=0x001020:yuv420p[{name}c];{cloth(seed + 50, 60, 0.8)}[{name}t];"
            f"[{name}c][{name}t]blend=c0_expr='clip(A+(0.3+A/200)*(B-128)\\,16\\,235)':c1_expr=A:c2_expr=A,{STILL}[{name}];")


def moved(x, y):
    """The part of a picture that is seen, and in the size of the movie."""
    return f"crop={4 * WIDTH}:{4 * HEIGHT}:x='160+{x}':y='120+{y}',scale={WIDTH}:{HEIGHT}:flags=area,format=yuv420p"


def page(name, rule, seed, line, right, ink, paper, blue, red):
    """Lines of something like words."""
    words = (f"lt(mod(Y\\,{line})\\,{line // 2})*gt(X\\,50)*lt(X\\,{right}+90*sin(floor(Y/{line})*5))*gt(Y\\,40)*lt(Y\\,320)"
             f"*gt(mod(X+37*floor(Y/{line})\\,61)\\,7)*gt(lum(X\\,Y)\\,128)")
    return (f"cellauto=size={WIDTH}x{HEIGHT}:rate=30:rule={rule}:random_seed={seed}:scroll=0:start_full=1,trim=end_frame=1,format=yuv420p,"
            f"geq=lum='if({words}\\,{ink}\\,{paper})':cb={blue}:cr={red},{STILL},fps=30[{name}];")


FRONT = ("140*sin(n/9)", "100*sin(n/30)")
# Movies whose name says what is hard about them. There is no sound.
MATERIALS = {
    "a camera that turns": painting("a", 1) + f"[a]{moved('150*sin(n/40)', '30*sin(n/20)')}[out]",
    "things that pass each other":
        painting("a", 2) + painting("b", 7) + f"[a]{moved('1.7*n', '0.6*n')}[back];[b]{moved(*FRONT)}[front];"
        f"{cloth(3, 3, 0.4)},lutyuv=y='clip((val-135)*30\\,0\\,255)',{moved(*FRONT)},extractplanes=y,split=3[m1][m2][m3];"
        "[m2]scale=iw/2:ih/2[mu];[m3]scale=iw/2:ih/2[mv];[m1][mu][mv]mergeplanes=0x001020:yuv420p[mask];[back][front][mask]maskedmerge[out]",
    "a grainy film": painting("a", 4) + f"[a]{moved('60*sin(n/50)', '0.5*n')},noise=alls=14:allf=t+u:all_seed=5[out]",
    "somebody in front of a camera that stands still":
        painting("a", 5) + painting("b", 9) + f"[a]{moved('0', '0')}[back];[b]{moved('20*sin(n/7)', '8*sin(n/5)')},crop=200:220:220:70[front];"
        "[back][front]overlay=x='220+6*sin(n/16)':y=140,noise=alls=4:allf=t+u:all_seed=6[out]",
    "slides with text": page("a", 110, 3, 24, 480, 30, 225, 128, 128) + page("b", 30, 8, 36, 420, 210, 50, 160, 110)
        + "[a][b]xfade=duration=0.3:offset=1.5[out]",
    "a zoom into fine detail": f"mandelbrot=size={WIDTH}x{HEIGHT}:rate=30:end_scale=0.05:start_scale=1.2[out]",
}

QUALITIES = {"omva": (22, 27, 32, 37), "ffmpeg": (18, 23, 28, 33)}


def run(*command):
    done = subprocess.run([str(part) for part in command], capture_output=True, text=True)
    if done.returncode:
        raise ValueError(f"{command[0]} failed: {(done.stderr or done.stdout)[-500:]}")
    return done


def make(graph, path):
    run("ffmpeg", "-nostdin", "-v", "error", "-filter_complex", graph, "-map", "[out]", "-frames:v", PICTURES, "-c:v", "libx264", "-qp", 4,
        "-pix_fmt", "yuv420p", "-threads", 1, path)


def measure(source, path):
    """The bytes of the pictures, and their quality by each measure."""
    packets = run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "packet=size", "-of", "csv=p=0", path).stdout.split()
    if len(packets) != PICTURES:
        raise ValueError(f"{len(packets)} pictures instead of {PICTURES}")
    graph = ("[0:v]setpts=N,split=3[a][b][c];[1:v]setpts=N,split=3[d][e][f];[a][d]psnr,nullsink;"
             "[b][e]ssim,nullsink;[c][f]libvmaf=n_threads=1")
    text = run("ffmpeg", "-nostdin", "-hide_banner", "-i", path, "-i", source, "-lavfi", graph, "-f", "null", "-").stderr
    psnr, ssim, vmaf = (float(re.search(pattern, text)[1]) for pattern in (r"PSNR y:([\d.]+)", r"SSIM Y:([\d.]+)", r"VMAF score: ([\d.]+)"))
    return sum(int(size.strip(",")) for size in packets), (psnr, -10 * math.log10(1 - ssim), vmaf)


def larger(ours, theirs):
    """How many times as large our files are at the same quality: Bjøntegaard's method.
    Both are four pairs of size and quality."""
    def logarithm(curve, at):
        # The polynomial through the four points.
        return sum(math.log(size) * math.prod((at - other) / (quality - other) for _, other in curve if other != quality) for size, quality in curve)

    low, high = (choose(end(q for _, q in curve) for curve in (ours, theirs)) for choose, end in ((max, min), (min, max)))
    if low >= high:
        raise ValueError("the qualities have nothing in common")
    # Simpson's rule is exact for polynomials of this degree.
    mean = [sum(weight * logarithm(curve, at) for weight, at in ((1, low), (4, (low + high) / 2), (1, high))) / 6 for curve in (ours, theirs)]
    return math.exp(mean[0] - mean[1])


def curves(folder, program):
    """For each material how many times as large OMVA's files are, by each measure."""
    known = [(size, quality) for size, quality in ((900, 40), (500, 36), (300, 33), (100, 28))]
    if abs(larger([(1.25 * size, quality) for size, quality in known], known) - 1.25) > 1e-9:
        raise ValueError("the curves are not compared rightly")

    def encode(material, side, quality):
        source = folder(f"sizes {material}.mp4")
        path = folder(f"sizes {material} {side} {quality}.mp4")
        if side == "omva":
            report = json.loads(run(program, source, "--output", path, "--qp", quality).stdout)
        else:
            run("ffmpeg", "-nostdin", "-v", "error", "-i", source, "-c:v", "libx264", "-crf", quality, "-g", 60, "-threads", 1, path)
        size, values = measure(source, path)
        if side == "omva" and abs(report["pictures"]["psnr_db"] - values[0]) > 0.02:
            raise ValueError(f"{material}: convert reports a PSNR of {report['pictures']['psnr_db']}, and ffmpeg measures {values[0]}")
        os.remove(path)
        return size, values

    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        list(pool.map(lambda name: make(MATERIALS[name], folder(f"sizes {name}.mp4")), MATERIALS))
        jobs = {(name, side, quality): pool.submit(encode, name, side, quality)
                for name in MATERIALS for side, qualities in QUALITIES.items() for quality in qualities}
    points = {name: {side: [jobs[name, side, quality].result() for quality in QUALITIES[side]] for side in QUALITIES} for name in MATERIALS}
    return {name: [larger(*([(size, values[i]) for size, values in points[name][side]] for side in ("omva", "ffmpeg"))) for i in range(len(MEASURES))]
            for name in MATERIALS}
