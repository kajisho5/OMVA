#!/usr/bin/env python3
"""Exact-match tests for the in-house H.264 backend (omva-cpu-h264).

Each case encodes a short synthetic clip with ffmpeg + libx264, feeds the
whole sequence of access units to the backend in one request (through the
harness in examples/h264_bundle_decode.rs) and compares every returned
frame byte for byte with ffmpeg's own decode of the same stream.

The coding tools libx264 never emits (picture order count type 1, long-term
references, memory management control operations, explicit weighted
bi-prediction, direct_8x8_inference_flag = 0, disable_deblocking_filter_idc
= 2) come from hand-built streams written by synth.py; ffmpeg must decode
those without a single warning before they are used. synth.py also supplies
sequences the backend must refuse, checked against the expected error.

A case also names the coding tools it is there for (NEEDS below). Before the
comparison the runner checks that the generated stream really contains
them: header-level tools by parsing the parameter sets and slice headers,
macroblock-level tools from ffmpeg's "-debug mb_type" dump. A stream that
lacks a tool its case names fails the case.

Every case is decoded five times: with the worker count the backend picks
by itself, on one thread (the serial loop), on three threads, with the frames
taken one after the other, and with every picture as the last one of requests
that ask for the last frame alone. All have to give the same answer (backend
contract 6.2, 6.3 and 8). The idr_chunks cases are there for that: requests
with several IDR access units, which the backend decodes side by side, one of
them with parameter sets that change in the middle of the request, and damaged
ones whose error has to be the error the serial loop reports.

Fixtures are generated at run time into a temporary directory and never
committed. Requirements: cargo, ffmpeg built with libx264, ffprobe.

    python3 tests/h264/run_tests.py            # all cases
    python3 tests/h264/run_tests.py -k cabac   # cases whose name contains "cabac"
    python3 tests/h264/run_tests.py --keep     # keep the work directory

Exit status: 0 all cases passed, 1 at least one case failed, 2 the test
could not run (missing tool, fixture generation failed).
"""

import argparse
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # keep the test directory free of __pycache__
sys.path[:0] = [HERE, os.path.dirname(HERE)]
import bits  # noqa: E402
import fields  # noqa: E402
import movies  # noqa: E402
import synth  # noqa: E402
ROOT = os.path.dirname(os.path.dirname(HERE))
HARNESS = os.path.join(ROOT, "target", "release", "examples", "h264_bundle_decode")

# The reference decode runs on one thread. With frame threads ffmpeg's output
# for pictures whose slices differ in direct prediction mode or reference lists
# depends on the thread count (observed with ffmpeg 6.1.1 on the hand-built
# streams), so a threaded decode is not a stable reference.
REFERENCE_THREADS = ["-threads", "1"]

# Worker counts every case is decoded with: None lets the backend choose,
# "1" is the serial loop. "each" takes the frames one after the other, and
# "last" asks for each picture on its own.
WORKER_COUNTS = [None, "1", "3", "each", "last"]


def harness(bundle, out, workers):
    return run([HARNESS, bundle, out] + ([workers] if workers else []))


def workers_name(workers):
    return "default workers" if workers is None else "workers=%s" % workers


class SetupError(Exception):
    pass


def run(cmd, **kw):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)


def must(cmd, what):
    r = run(cmd)
    if r.returncode != 0:
        raise SetupError("%s failed: %s\n%s" % (what, " ".join(cmd), r.stderr.decode("utf-8", "replace")[-2000:]))
    return r


# --------------------------------------------------------------------------
# Clip sources (ffmpeg lavfi graphs). All content is synthetic.
# --------------------------------------------------------------------------

def src_pan(w, h):
    # A window panning over a test pattern: real motion in every frame and
    # motion vectors that reach outside the picture at the borders.
    return "testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*5,400)':y='mod(n*3,300)'" % (w, h)


def src_fade(w, h):
    # Brightness ramps make the encoder choose explicit weighted prediction.
    return ("testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*2,400)':y='mod(n,300)',"
            "fade=t=in:st=0:d=0.6,fade=t=out:st=0.9:d=0.6" % (w, h))


def src_cuts(w, h):
    # Abrupt content changes with scene-cut detection disabled force intra
    # macroblocks inside P and B pictures.
    return ("testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*5,400)':y='mod(n*3,300)',"
            "hue=h='90*floor(n/7)',rotate='if(lt(mod(n,14),7),0,PI)',noise=alls=12:allf=t" % (w, h))


def src_noise(w, h):
    # Strong temporal noise: incompressible content at a very low QP makes
    # the encoder fall back to I_PCM macroblocks.
    return "testsrc2=size=%dx%d:rate=30,noise=alls=100:allf=t+u" % (w, h)


def src_half_noise(w, h):
    # Left half incompressible noise, right half clean: I_PCM macroblocks
    # next to ordinary ones in I, P and B pictures.
    return ("testsrc2=size=%dx%d:rate=30,split[a][b];[a]noise=alls=100:allf=t+u,crop=%d:%d:0:0[l];"
            "[b]crop=%d:%d:%d:0[r];[l][r]hstack" % (w, h, w // 2, h, w // 2, h, w // 2))


# name, source, (w, h), frames, profile, x264 params
CASES = [
    ("p_cavlc_nodeblock", src_pan, (176, 144), 24, "baseline", "no-deblock=1:ref=1:partitions=all:scenecut=0"),
    ("p_cavlc", src_pan, (176, 144), 24, "baseline", "ref=1:partitions=all:scenecut=0"),
    ("p_cavlc_multiref", src_pan, (176, 144), 40, "baseline", "ref=5:partitions=all:scenecut=0:keyint=250"),
    ("p_cavlc_crop", src_pan, (182, 118), 20, "baseline", "ref=2:partitions=all:scenecut=0"),
    ("p_cavlc_slices", src_pan, (176, 144), 20, "baseline", "ref=2:slices=4:scenecut=0"),
    ("p_cavlc_slice_max_mbs", src_pan, (176, 144), 20, "baseline", "ref=2:slice-max-mbs=7:scenecut=0"),
    ("p_cavlc_intra_mbs", src_cuts, (176, 144), 30, "baseline", "ref=2:scenecut=0:keyint=250"),
    ("p_cavlc_constrained_intra", src_cuts, (176, 144), 30, "baseline",
     "ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("p_cavlc_qp_low", src_pan, (176, 144), 12, "baseline", "qp=8:ref=2:scenecut=0"),
    ("p_cavlc_qp_high", src_pan, (176, 144), 20, "baseline", "qp=44:ref=2:scenecut=0"),
    ("p_cavlc_chroma_qp_deblock_offsets", src_pan, (176, 144), 20, "baseline",
     "ref=2:scenecut=0:chroma-qp-offset=4:deblock=3,-2"),
    ("p_cabac_nodeblock", src_pan, (176, 144), 24, "main", "no-deblock=1:bframes=0:ref=1:partitions=all:scenecut=0"),
    ("p_cabac", src_pan, (176, 144), 24, "main", "bframes=0:ref=3:partitions=all:scenecut=0"),
    ("p_cabac_idc0", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=0:scenecut=0"),
    ("p_cabac_idc1", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=1:scenecut=0"),
    ("p_cabac_idc2", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=2:scenecut=0"),
    ("p_cabac_intra_mbs", src_cuts, (176, 144), 30, "main", "bframes=0:ref=2:scenecut=0:keyint=250"),
    ("p_cabac_constrained_intra", src_cuts, (176, 144), 30, "main",
     "bframes=0:ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("p_cabac_slices", src_pan, (176, 144), 20, "main", "bframes=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("p_cavlc_weighted", src_fade, (176, 144), 45, "main", "cabac=0:bframes=0:ref=3:weightp=2:scenecut=0"),
    ("p_cabac_weighted", src_fade, (176, 144), 45, "main", "bframes=0:ref=3:weightp=2:scenecut=0"),
    ("b_cavlc_spatial_nodeblock", src_pan, (176, 144), 24, "main",
     "cabac=0:no-deblock=1:bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cavlc_spatial", src_pan, (176, 144), 24, "main",
     "cabac=0:bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cavlc_temporal", src_pan, (176, 144), 24, "main",
     "cabac=0:bframes=2:b-adapt=0:b-pyramid=none:direct=temporal:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_spatial", src_pan, (176, 144), 24, "main",
     "bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_temporal", src_pan, (176, 144), 24, "main",
     "bframes=2:b-adapt=0:b-pyramid=none:direct=temporal:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_idc1", src_pan, (176, 144), 16, "main", "bframes=2:b-adapt=0:cabac-idc=1:ref=2:scenecut=0"),
    ("b_cabac_idc2", src_pan, (176, 144), 16, "main", "bframes=2:b-adapt=0:cabac-idc=2:ref=2:scenecut=0"),
    ("b_cavlc_pyramid", src_pan, (176, 144), 40, "main",
     "cabac=0:bframes=3:b-adapt=0:b-pyramid=normal:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cabac_pyramid", src_pan, (176, 144), 40, "main",
     "bframes=3:b-adapt=0:b-pyramid=normal:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cabac_pyramid_strict", src_pan, (176, 144), 40, "main",
     "bframes=3:b-adapt=0:b-pyramid=strict:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cavlc_implicit_weight", src_fade, (176, 144), 45, "main",
     "cabac=0:bframes=3:b-adapt=0:b-pyramid=normal:ref=3:weightb=1:weightp=0:scenecut=0"),
    ("b_cabac_implicit_weight", src_fade, (176, 144), 45, "main",
     "bframes=3:b-adapt=0:b-pyramid=normal:ref=3:weightb=1:weightp=0:scenecut=0"),
    ("b_cabac_weightp_weightb", src_fade, (176, 144), 45, "main",
     "bframes=2:b-adapt=0:ref=3:weightb=1:weightp=2:scenecut=0"),
    ("b_cabac_intra_mbs", src_cuts, (176, 144), 30, "main", "bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("b_cavlc_intra_mbs", src_cuts, (176, 144), 30, "main", "cabac=0:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("b_cabac_slices", src_pan, (176, 144), 24, "main", "bframes=2:b-adapt=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("b_cavlc_slices", src_pan, (176, 144), 24, "main", "cabac=0:bframes=2:b-adapt=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("b_cabac_open_gop", src_pan, (176, 144), 40, "main", "bframes=2:b-adapt=0:ref=2:keyint=12:min-keyint=12:open-gop=1:scenecut=0"),
    ("high_cavlc_8x8", src_pan, (176, 144), 24, "high",
     "cabac=0:8x8dct=1:bframes=2:b-adapt=0:ref=3:partitions=all:scenecut=0"),
    ("high_cabac_8x8", src_pan, (176, 144), 24, "high", "8x8dct=1:bframes=2:b-adapt=0:ref=3:partitions=all:scenecut=0"),
    ("high_cabac_8x8_intra_mbs", src_cuts, (176, 144), 30, "high", "8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("high_cavlc_8x8_intra_mbs", src_cuts, (176, 144), 30, "high",
     "cabac=0:8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("high_cabac_8x8_constrained_intra", src_cuts, (176, 144), 30, "high",
     "8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("high_cabac_cqm_jvt", src_pan, (176, 144), 24, "high", "8x8dct=1:cqm=jvt:bframes=2:b-adapt=0:ref=2:scenecut=0"),
    ("high_cavlc_cqm_jvt", src_pan, (176, 144), 24, "high", "cabac=0:8x8dct=1:cqm=jvt:bframes=2:b-adapt=0:ref=2:scenecut=0"),
    ("high_cqm_without_8x8", src_pan, (176, 144), 12, "high", "8x8dct=0:cqm=jvt:bframes=2:b-adapt=0:ref=2:scenecut=0"),
    ("high_cabac_defaults", src_pan, (320, 240), 30, "high", ""),
    ("high_cabac_crop", src_pan, (322, 182), 20, "high", "bframes=2:ref=3"),
    ("b_cavlc_pyramid_temporal", src_pan, (176, 144), 40, "main",
     "cabac=0:bframes=3:b-adapt=0:b-pyramid=normal:direct=temporal:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cabac_pyramid_temporal", src_pan, (176, 144), 40, "main",
     "bframes=3:b-adapt=0:b-pyramid=normal:direct=temporal:ref=4:weightb=1:weightp=0:scenecut=0"),
    # psy=0 with subme>=6 is what lets x264 choose I_PCM.
    # Several IDR access units in one request: decoded in IDR-bounded parts on worker threads.
    ("idr_chunks_cabac", src_pan, (176, 144), 44, "main", "bframes=2:b-adapt=0:ref=2:keyint=6:min-keyint=6:scenecut=0"),
    ("idr_chunks_cavlc_slices", src_pan, (176, 144), 30, "baseline", "ref=2:keyint=4:min-keyint=4:scenecut=0:slices=3"),
    ("idr_chunks_high_pyramid", src_cuts, (176, 144), 40, "high",
     "8x8dct=1:bframes=3:b-adapt=0:b-pyramid=normal:ref=3:keyint=9:min-keyint=9:scenecut=0"),
    ("pcm_cavlc", src_noise, (64, 48), 6, "main", "cabac=0:qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0:psy=0:subme=7"),
    ("pcm_cabac", src_noise, (64, 48), 6, "main", "qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0:psy=0:subme=7"),
    ("pcm_cavlc_mixed", src_half_noise, (96, 64), 8, "main",
     "cabac=0:qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0:psy=0:subme=7"),
    ("pcm_cabac_mixed", src_half_noise, (96, 64), 8, "main",
     "qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0:psy=0:subme=7"),
]

# What each case is there for. Tags come from stream_features() below.
#   header level : slice.P, cavlc, cabac_init_idc.1, refs.l0>1, direct.temporal ...
#   mb level     : mb.<picture type>.<ffmpeg mb_type letter>, part.<picture type>.<+ - |>
#                  letters: i intra NxN, I intra 16x16, P I_PCM, S P_Skip, d B_Skip,
#                  D direct with residual, > list 0, < list 1, X bi-predicted
P_INTER = "slice.P mb.P.> mb.P.S part.P.+ part.P.- part.P.|"
B_INTER = "slice.B mb.B.> mb.B.< mb.B.X mb.B.d mb.B.D part.B.+ part.B.- part.B.|"
NEEDS = {
    "p_cavlc_nodeblock": "cavlc deblock_idc.1 " + P_INTER,
    "p_cavlc": "cavlc deblock_idc.0 poc_type.2 " + P_INTER,
    "p_cavlc_multiref": "cavlc refs.l0>1 " + P_INTER,
    "p_cavlc_crop": "cavlc crop " + P_INTER,
    "p_cavlc_slices": "cavlc multi_slice " + P_INTER,
    "p_cavlc_slice_max_mbs": "cavlc multi_slice " + P_INTER,
    "p_cavlc_intra_mbs": "cavlc mb.P.i mb.P.I " + P_INTER,
    "p_cavlc_constrained_intra": "cavlc constrained_intra mb.P.i mb.P.I " + P_INTER,
    "p_cavlc_qp_low": "cavlc qp<=10 " + P_INTER,
    "p_cavlc_qp_high": "cavlc qp>=40 deblock_idc.0 " + P_INTER,
    "p_cavlc_chroma_qp_deblock_offsets": "cavlc chroma_qp_offset deblock_offsets " + P_INTER,
    "p_cabac_nodeblock": "cabac deblock_idc.1 " + P_INTER,
    "p_cabac": "cabac refs.l0>1 " + P_INTER,
    "p_cabac_idc0": "cabac cabac_init_idc.0 " + P_INTER,
    "p_cabac_idc1": "cabac cabac_init_idc.1 " + P_INTER,
    "p_cabac_idc2": "cabac cabac_init_idc.2 " + P_INTER,
    "p_cabac_intra_mbs": "cabac mb.P.i mb.P.I " + P_INTER,
    "p_cabac_constrained_intra": "cabac constrained_intra mb.P.i mb.P.I " + P_INTER,
    "p_cabac_slices": "cabac multi_slice " + P_INTER,
    "p_cavlc_weighted": "cavlc weights.explicit_p refs.l0>1 " + P_INTER,
    "p_cabac_weighted": "cabac weights.explicit_p refs.l0>1 " + P_INTER,
    "b_cavlc_spatial_nodeblock": "cavlc deblock_idc.1 direct.spatial " + B_INTER,
    "b_cavlc_spatial": "cavlc deblock_idc.0 direct.spatial poc_type.0 " + B_INTER,
    "b_cavlc_temporal": "cavlc direct.temporal " + B_INTER,
    "b_cabac_spatial": "cabac direct.spatial " + B_INTER,
    "b_cabac_temporal": "cabac direct.temporal " + B_INTER,
    "b_cabac_idc1": "cabac cabac_init_idc.1 " + B_INTER,
    "b_cabac_idc2": "cabac cabac_init_idc.2 " + B_INTER,
    "b_cavlc_pyramid": "cavlc b_ref refs.l0>1 refs.l1>1 " + B_INTER,
    "b_cabac_pyramid": "cabac b_ref refs.l0>1 refs.l1>1 " + B_INTER,
    "b_cabac_pyramid_strict": "cabac b_ref refs.l0>1 refs.l1>1 " + B_INTER,
    "b_cavlc_implicit_weight": "cavlc weights.implicit b_ref refs.l1>1 " + B_INTER,
    "b_cabac_implicit_weight": "cabac weights.implicit b_ref refs.l1>1 " + B_INTER,
    "b_cabac_weightp_weightb": "cabac weights.explicit_p weights.implicit " + B_INTER,
    "b_cabac_intra_mbs": "cabac mb.B.i mb.B.I mb.P.i mb.P.I " + B_INTER,
    "b_cavlc_intra_mbs": "cavlc mb.B.i mb.B.I mb.P.i mb.P.I " + B_INTER,
    "b_cabac_slices": "cabac multi_slice " + B_INTER,
    "b_cavlc_slices": "cavlc multi_slice " + B_INTER,
    "b_cabac_open_gop": "cabac non_idr_i " + B_INTER,
    "high_cavlc_8x8": "cavlc transform8x8 " + P_INTER + " " + B_INTER,
    "high_cabac_8x8": "cabac transform8x8 " + P_INTER + " " + B_INTER,
    "high_cabac_8x8_intra_mbs": "cabac transform8x8 mb.B.i mb.P.i " + B_INTER,
    "high_cavlc_8x8_intra_mbs": "cavlc transform8x8 mb.B.i mb.P.i " + B_INTER,
    "high_cabac_8x8_constrained_intra": "cabac transform8x8 constrained_intra mb.B.i mb.P.i " + B_INTER,
    "high_cabac_cqm_jvt": "cabac transform8x8 scaling_matrix " + B_INTER,
    "high_cavlc_cqm_jvt": "cavlc transform8x8 scaling_matrix " + B_INTER,
    "high_cqm_without_8x8": "cabac scaling_matrix " + B_INTER,
    "high_cabac_defaults": "cabac transform8x8 b_ref weights.explicit_p weights.implicit " + B_INTER,
    "high_cabac_crop": "cabac transform8x8 crop " + B_INTER,
    "b_cavlc_pyramid_temporal": "cavlc direct.temporal b_ref refs.l0>1 refs.l1>1 " + B_INTER,
    "b_cabac_pyramid_temporal": "cabac direct.temporal weights.implicit b_ref refs.l0>1 refs.l1>1 " + B_INTER,
    "idr_chunks_cabac": "cabac idr>=4 " + B_INTER,
    "idr_chunks_cavlc_slices": "cavlc idr>=4 multi_slice " + P_INTER,
    "idr_chunks_high_pyramid": "cabac idr>=4 transform8x8 b_ref " + B_INTER,
    "pcm_cavlc": "cavlc mb.I.P mb.P.P mb.B.P",
    "pcm_cabac": "cabac mb.I.P mb.P.P mb.B.P",
    "pcm_cavlc_mixed": "cavlc mb.I.P mb.P.P mb.B.P mb.P.> mb.B.X mb.I.i",
    "pcm_cabac_mixed": "cabac mb.I.P mb.P.P mb.B.P mb.P.> mb.B.X mb.I.i",
}


# --------------------------------------------------------------------------
# Annex B -> bundle
# --------------------------------------------------------------------------

def split_annexb(data):
    """Return the NAL units of an Annex B byte stream (without start codes)."""
    nals = []
    i = 0
    n = len(data)
    starts = []
    while True:
        j = data.find(b"\x00\x00\x01", i)
        if j < 0:
            break
        starts.append(j)
        i = j + 3
    for k, s in enumerate(starts):
        end = starts[k + 1] if k + 1 < len(starts) else n
        nal = data[s + 3:end]
        # Bytes before the next start code that are zero belong to that
        # start code (zero_byte / trailing_zero_8bits), not to this NAL.
        if k + 1 < len(starts):
            nal = nal.rstrip(b"\x00")
        if nal:
            nals.append(nal)
    return nals


def first_ue(payload):
    """First ue(v) of a NAL payload (first_mb_in_slice of a slice)."""
    bitpos = 0

    def bit():
        nonlocal bitpos
        b = (payload[bitpos >> 3] >> (7 - (bitpos & 7))) & 1
        bitpos += 1
        return b

    zeros = 0
    while bit() == 0:
        zeros += 1
    v = 0
    for _ in range(zeros):
        v = (v << 1) | bit()
    return (1 << zeros) - 1 + v


def group_access_units(nals):
    """Group NAL units into access units (frames only, no redundant pictures)."""
    sps, pps, aus = [], [], []
    cur, cur_has_slice = [], False
    for nal in nals:
        t = nal[0] & 0x1F
        starts_new = False
        if t in (1, 5):
            starts_new = cur_has_slice and first_ue(nal[1:]) == 0
        elif t in (6, 7, 8, 9):
            starts_new = cur_has_slice
        if starts_new:
            aus.append(cur)
            cur, cur_has_slice = [], False
        if t == 7 and nal not in sps:
            sps.append(nal)
        if t == 8 and nal not in pps:
            pps.append(nal)
        if t in (1, 5):
            cur_has_slice = True
        cur.append(nal)
    if cur_has_slice:
        aus.append(cur)
    return sps, pps, aus


def write_bundle(path, sps, pps, aus, times, timescale):
    out = bytearray(b"OMVB1\n")
    out += struct.pack(">BI", 4, timescale)
    out += struct.pack(">H", len(sps))
    for s in sps:
        out += struct.pack(">I", len(s)) + s
    out += struct.pack(">H", len(pps))
    for p in pps:
        out += struct.pack(">I", len(p)) + p
    out += struct.pack(">I", len(aus))
    for au, (pts, dts) in zip(aus, times):
        body = b"".join(struct.pack(">I", len(n)) + n for n in au)
        out += struct.pack(">qqI", pts, dts, len(body)) + body
    with open(path, "wb") as f:
        f.write(out)


# --------------------------------------------------------------------------
# What a stream contains
# --------------------------------------------------------------------------

def header_features(nals):
    """Tags for the coding tools visible in parameter sets and slice headers."""
    f = set()
    spss, ppss = {}, {}
    for nal in nals:
        t = nal[0] & 0x1F
        if t == 7:
            sps = bits.parse_sps(nal)
            spss[sps["id"]] = sps
            f.add("poc_type.%d" % sps["poc_type"])
            f.add("direct8x8inf.%d" % int(sps["direct_8x8_inference"]))
            if sps["cropping"]:
                f.add("crop")
            if sps["scaling_matrix"]:
                f.add("scaling_matrix")
            if sps["gaps_in_frame_num_allowed"]:
                f.add("gaps_allowed")
        elif t == 8:
            pps = bits.parse_pps(nal)
            ppss[pps["id"]] = pps
            f.add("cabac" if pps["cabac"] else "cavlc")
            if pps["transform_8x8"]:
                f.add("transform8x8")
            if pps["scaling_matrix"]:
                f.add("scaling_matrix")
            if pps["constrained_intra_pred"]:
                f.add("constrained_intra")
            if pps["chroma_qp_index_offset"]:
                f.add("chroma_qp_offset")
        elif t in (1, 5):
            h = bits.parse_slice_header(nal, spss, ppss)
            f.add("slice." + h["type"])
            if h["first_mb"] != 0:
                f.add("multi_slice")
            if h["type"] == "I" and not h["idr"]:
                f.add("non_idr_i")
            if h["type"] == "B":
                f.add("direct.spatial" if h["direct_spatial"] else "direct.temporal")
                if h["ref_idc"]:
                    f.add("b_ref")
                if h["pps"]["weighted_bipred_idc"] == 2:
                    f.add("weights.implicit")
                if h["explicit_weights"]:
                    f.add("weights.explicit_b")
                if h["num_ref_idx"][1] > 1:
                    f.add("refs.l1>1")
            if h["type"] == "P" and h["explicit_weights"]:
                f.add("weights.explicit_p")
            if h["type"] != "I" and h["num_ref_idx"][0] > 1:
                f.add("refs.l0>1")
            for lst in h["list_mod"]:
                for op, _ in lst:
                    f.add("list_mod.%d" % op)
            for op in h["mmco"]:
                f.add("mmco.%d" % op)
            if h["long_term_reference_flag"]:
                f.add("long_term_idr")
            if "cabac_init_idc" in h:
                f.add("cabac_init_idc.%d" % h["cabac_init_idc"])
            f.add("deblock_idc.%d" % h["deblock_idc"])
            if h["deblock_offsets"] != (0, 0):
                f.add("deblock_offsets")
            if h["slice_qp"] <= 10:
                f.add("qp<=10")
            if h["slice_qp"] >= 40:
                f.add("qp>=40")
    idr_pictures = sum(1 for nal in nals if nal[0] & 0x1F == 5 and first_ue(nal[1:]) == 0)
    if idr_pictures >= 4:
        f.add("idr>=4")
    size = None
    for sps in spss.values():
        size = (sps["width_mbs"], sps["height_mbs"])
    return f, size


MB_DUMP_LINE = re.compile(r"^\[h264 @ [0-9a-fx]+\] (.*)$")


def mb_features(h264, mb_size):
    """Macroblock-level tags from ffmpeg's mb_type dump.

    Returns None when the dump holds no macroblock rows (an ffmpeg whose
    debug output has another form); the caller then reports the
    macroblock-level tags as unchecked instead of guessing.
    """
    mbw, mbh = mb_size
    r = run(["ffmpeg", "-v", "debug", "-debug", "mb_type", "-threads", "1", "-f", "h264", "-i", h264,
             "-f", "null", "-"])
    f = set()
    ptype, rows, total = None, 0, 0
    for line in r.stderr.decode("utf-8", "replace").splitlines():
        m = MB_DUMP_LINE.match(line)
        if not m:
            continue
        body = m.group(1)
        if body.startswith("New frame, type: "):
            ptype, rows = body[-1], 0
            continue
        if ptype is None or rows >= mbh or len(body) != 3 * mbw:
            continue
        rows += 1
        total += 1
        for i in range(mbw):
            f.add("mb.%s.%s" % (ptype, body[3 * i]))
            if body[3 * i + 1] != " ":
                f.add("part.%s.%s" % (ptype, body[3 * i + 1]))
    return f if total else None


def missing_features(h264, nals, needs):
    """(missing tags, unchecked tags) for a stream and the tags its case names."""
    hf, mb_size = header_features(nals)
    wanted = needs.split()
    mb_wanted = [t for t in wanted if t.startswith(("mb.", "part."))]
    mf = mb_features(h264, mb_size) if mb_wanted else set()
    missing, unchecked = [], []
    for t in wanted:
        if t.startswith(("mb.", "part.")):
            if mf is None:
                unchecked.append(t)
            elif t not in mf:
                missing.append(t)
        elif t not in hf:
            missing.append(t)
    return missing, unchecked


# --------------------------------------------------------------------------
# One case
# --------------------------------------------------------------------------

def packet_times(mp4):
    r = must(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts,dts",
              "-of", "csv=p=0", mp4], "ffprobe")
    times = []
    for line in r.stdout.decode().split():
        pts, dts = line.split(",")[:2]
        times.append((int(pts), int(dts)))
    return times


def make_fixture(work, name, source, size, frames, profile, params):
    w, h = size
    mp4 = os.path.join(work, name + ".mp4")
    cmd = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", source(w, h), "-frames:v", str(frames),
           "-c:v", "libx264", "-profile:v", profile, "-pix_fmt", "yuv420p", "-threads", "1"]
    if params:
        cmd += ["-x264-params", params]
    cmd += [mp4]
    must(cmd, "encode")
    h264 = os.path.join(work, name + ".h264")
    must(["ffmpeg", "-v", "error", "-y", "-i", mp4, "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", h264],
         "annex b extraction")
    ref = os.path.join(work, name + ".ref.yuv")
    must(["ffmpeg", "-v", "error", "-y"] + REFERENCE_THREADS + ["-f", "h264", "-i", h264, "-fps_mode", "passthrough",
          "-f", "rawvideo", "-pix_fmt", "yuv420p", ref], "reference decode")
    with open(h264, "rb") as f:
        nals = split_annexb(f.read())
    sps, pps, aus = group_access_units(nals)
    times = packet_times(mp4)
    if len(times) != len(aus) or len(aus) != frames:
        raise SetupError("%s: %d packets, %d access units, %d frames requested" % (name, len(times), len(aus), frames))
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, sps, pps, aus, times, 15360)
    return bundle, ref, h264, nals


def compare(out_path, ref_path, size, frames):
    w, h = size
    fsize = w * h * 3 // 2
    with open(out_path, "rb") as f:
        got = f.read()
    with open(ref_path, "rb") as f:
        ref = f.read()
    if len(ref) != fsize * frames:
        raise SetupError("reference has %d bytes, expected %d" % (len(ref), fsize * frames))
    if len(got) != len(ref):
        return "output has %d bytes, reference %d" % (len(got), len(ref))
    if got == ref:
        return None
    for i in range(frames):
        a = got[i * fsize:(i + 1) * fsize]
        b = ref[i * fsize:(i + 1) * fsize]
        if a != b:
            pos = next(k for k in range(fsize) if a[k] != b[k])
            if pos < w * h:
                where = "luma x=%d y=%d" % (pos % w, pos // w)
            else:
                c = pos - w * h
                plane = "cb" if c < (w // 2) * (h // 2) else "cr"
                c %= (w // 2) * (h // 2)
                where = "%s x=%d y=%d" % (plane, c % (w // 2), c // (w // 2))
            ndiff = sum(1 for k in range(fsize) if a[k] != b[k])
            return "first mismatch in output frame %d at %s (%d differing bytes in that frame)" % (i, where, ndiff)
    return "mismatch"


def run_case(work, case):
    name, source, size, frames, profile, params = case
    bundle, ref, h264, nals = make_fixture(work, name, source, size, frames, profile, params)
    missing, unchecked = missing_features(h264, nals, NEEDS[name])
    if missing:
        return "the generated stream does not contain: %s" % " ".join(missing), unchecked
    problem = decode_and_compare(work, name, bundle, ref, size, frames)
    return problem, unchecked


def run_synth_case(work, name):
    """A stream written by synth.py: ffmpeg must decode it without complaint, then the backend must match."""
    builder, needs = synth.SCENARIOS[name]
    s = builder()
    sps, pps, aus, times, annexb = s.build()
    size = (s.mb_w * 16, s.mb_h * 16)
    h264 = os.path.join(work, name + ".h264")
    with open(h264, "wb") as f:
        f.write(annexb)
    ref = os.path.join(work, name + ".ref.yuv")
    r = must(["ffmpeg", "-v", "warning", "-y"] + REFERENCE_THREADS + ["-f", "h264", "-i", h264, "-fps_mode",
              "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", ref], "reference decode")
    said = r.stderr.decode("utf-8", "replace").strip()
    if said:
        raise SetupError("%s: ffmpeg does not accept the hand-built stream cleanly:\n%s" % (name, said[-1500:]))
    missing, unchecked = missing_features(h264, split_annexb(annexb), needs)
    if missing:
        return "the generated stream does not contain: %s" % " ".join(missing), unchecked
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, [sps], [pps], aus, times, 12800)
    return decode_and_compare(work, name, bundle, ref, size, len(aus)), unchecked


def run_error_case(work, name):
    """A sequence the backend must refuse with a given error category and code."""
    builder, expected = synth.ERROR_SCENARIOS[name]
    sps, pps, aus, times = builder()
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, [sps], [pps], aus, times, 12800)
    said = None
    for workers in WORKER_COUNTS:
        r = harness(bundle, os.path.join(work, name + ".out.yuv"), workers)
        text = r.stdout.decode("utf-8", "replace").strip()
        last = text.splitlines()[-1] if text else ""
        if not (r.returncode == 1 and last.startswith("error " + expected + " ")):
            return "%s: expected 'error %s', got exit status %d and '%s'" % (
                workers_name(workers), expected, r.returncode, last[:200]), []
        if said is not None and text != said:
            return "%s reports '%s', %s reported '%s'" % (
                workers_name(workers), last[:200], workers_name(WORKER_COUNTS[0]), said.splitlines()[-1][:200]), []
        said = text
    return None, []


def decode_and_compare(work, name, bundle, ref, size, frames):
    out = os.path.join(work, name + ".out.yuv")
    said = None
    for workers in WORKER_COUNTS:
        r = harness(bundle, out, workers)
        text = r.stdout.decode("utf-8", "replace").strip()
        if r.returncode != 0:
            return "%s: backend returned: %s %s" % (
                workers_name(workers), text.splitlines()[-1] if text else "", r.stderr.decode("utf-8", "replace")[-400:])
        lines = text.splitlines()
        if lines[0] != "frames %d" % frames:
            return "%s: expected %d frames, got '%s'" % (workers_name(workers), frames, lines[0])
        problem = compare(out, ref, size, frames)
        if problem:
            return "%s: %s" % (workers_name(workers), problem)
        if said is not None and text != said:
            return "%s lists the frames differently from %s" % (workers_name(workers), workers_name(WORKER_COUNTS[0]))
        said = text
    return None


# --------------------------------------------------------------------------
# Requests with several IDR access units, built from two encodes
# --------------------------------------------------------------------------

def idr_starts(aus):
    return [i for i, au in enumerate(aus) if any(n[0] & 0x1F == 5 for n in au)]


def chunk_streams(work):
    """Two encodes of the same size whose parameter sets share their ids but differ in content."""
    a = make_fixture(work, "idr_chunks_part_a", src_pan, (176, 144), 24, "main",
                     "bframes=2:b-adapt=0:ref=2:keyint=6:min-keyint=6:scenecut=0")
    b = make_fixture(work, "idr_chunks_part_b", src_cuts, (176, 144), 20, "high",
                     "cabac=0:8x8dct=1:bframes=1:b-adapt=0:ref=3:keyint=5:min-keyint=5:scenecut=0:weightp=0")
    parts = []
    for bundle, ref, h264, nals in (a, b):
        sps, pps, aus = group_access_units(nals)
        if len(sps) != 1 or len(pps) != 1:
            raise SetupError("idr_chunks: expected one SPS and one PPS per encode, got %d and %d" % (len(sps), len(pps)))
        with open(ref, "rb") as f:
            parts.append((sps, pps, aus, f.read()))
    if parts[0][0] == parts[1][0] or parts[0][1] == parts[1][1]:
        raise SetupError("idr_chunks: the two encodes carry the same parameter sets")
    return parts


def strip_params(aus):
    return [[n for n in au if n[0] & 0x1F not in (7, 8)] for au in aus]


def run_param_change_case(work, name):
    """Parameter sets replaced in-band halfway: parts before the change keep the old ones."""
    (sps_a, pps_a, aus_a, ref_a), (sps_b, pps_b, aus_b, ref_b) = chunk_streams(work)
    aus_a, aus_b = strip_params(aus_a), strip_params(aus_b)
    if len(idr_starts(aus_a)) < 3 or len(idr_starts(aus_b)) < 3:
        raise SetupError("%s: the encodes do not have three IDR pictures each" % name)
    aus = aus_a + [sps_b + pps_b + aus_b[0]] + aus_b[1:]
    # Presentation order inside each part is its decoder's business; the
    # request only has to keep the two parts apart, so the second part's
    # times start after the first part's.
    order_a = packet_times(os.path.join(work, "idr_chunks_part_a.mp4"))
    order_b = packet_times(os.path.join(work, "idr_chunks_part_b.mp4"))
    shift = max(p for p, _ in order_a) + 512 - min(p for p, _ in order_b)
    times = order_a + [(p + shift, d + shift) for p, d in order_b]
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, sps_a, pps_a, aus, times, 15360)
    ref = os.path.join(work, name + ".ref.yuv")
    with open(ref, "wb") as f:
        f.write(ref_a + ref_b)
    return decode_and_compare(work, name, bundle, ref, (176, 144), len(aus)), []


def damage_truncate(aus, i):
    """Cut the last slice NAL unit of access unit i down to its first bytes."""
    au = list(aus[i])
    k = max(j for j, n in enumerate(au) if n[0] & 0x1F in (1, 5))
    au[k] = au[k][:6]
    return aus[:i] + [au] + aus[i + 1:]


def damage_drop(aus, i):
    return aus[:i] + aus[i + 1:]


def damage_no_slice(aus, i):
    """Leave access unit i without a slice NAL unit."""
    return aus[:i] + [[b"\x06\x05\x01\x00\x80"]] + aus[i + 1:]


def run_damaged_case(work, name):
    """Damaged requests: whatever the serial loop answers, every worker count has to answer."""
    (sps_a, pps_a, aus_a, _), _ = chunk_streams(work)
    aus = strip_params(aus_a)
    starts = idr_starts(aus)
    if len(starts) < 4:
        raise SetupError("%s: fewer than four IDR pictures" % name)
    variants = {
        # an error in the third part
        "late": damage_no_slice(aus, starts[2] + 2),
        # errors in the second and the last part: the earlier one is the answer
        "two": damage_no_slice(damage_drop(aus, starts[1] + 1), starts[3]),
        # an error in the first part while the later parts are whole
        "first": damage_no_slice(aus, 1),
        # a reference picture missing in the second part
        "dropped": damage_drop(aus, starts[1] + 1),
        # an access unit with an IDR slice and a non-IDR slice at the start of a part
        "mixed": aus[:starts[2]] + [aus[starts[2]] + aus[starts[2] + 1]] + aus[starts[2] + 2:],
        # slice data cut short, in an IDR picture and in a later picture
        "cut_idr": damage_truncate(aus, starts[2]),
        "cut": damage_truncate(aus, starts[1] + 2),
    }
    for vname, vaus in sorted(variants.items()):
        times = [(i * 512, i * 512) for i in range(len(vaus))]
        bundle = os.path.join(work, "%s.%s.bundle" % (name, vname))
        write_bundle(bundle, sps_a, pps_a, vaus, times, 15360)
        answers = []
        for workers in WORKER_COUNTS:
            out = os.path.join(work, "%s.%s.%s.yuv" % (name, vname, workers or "auto"))
            if os.path.exists(out):
                os.remove(out)
            r = harness(bundle, out, workers)
            if r.returncode not in (0, 1):
                return "%s, %s: harness exit status %d: %s" % (
                    vname, workers_name(workers), r.returncode, r.stderr.decode("utf-8", "replace")[-300:]), []
            data = b""
            if r.returncode == 0:
                with open(out, "rb") as f:
                    data = f.read()
            answers.append((r.returncode, r.stdout, data))
        serial = answers[WORKER_COUNTS.index("1")]
        for workers, answer in zip(WORKER_COUNTS, answers):
            if answer != serial:
                def last(a):
                    t = a[1].decode("utf-8", "replace").strip().splitlines()
                    return t[-1][:160] if t else ""
                return "%s: %s answers '%s', the serial loop '%s'" % (vname, workers_name(workers), last(answer), last(serial)), []
        if serial[0] != 1:
            return "%s: the damaged request was not refused" % vname, []
    return None, []


def with_second_chroma_offset(pps, offset):
    """The PPS NAL unit with another second_chroma_qp_index_offset, which is its last syntax element."""
    old = bits.parse_pps(pps)
    before = bits.BitWriter()
    before.se(old["chroma_qp_index_offset"])
    r = bits.BitReader(pps[1:])
    all_bits = [r.u(1) for _ in range(r.last_one)]
    k = len(all_bits) - len(before.bits)
    if not old["transform_8x8"] or all_bits[k:] != before.bits:
        raise SetupError("the PPS does not end with a second_chroma_qp_index_offset equal to the first one")
    w = bits.BitWriter()
    w.bits = all_bits[:k]
    w.se(offset)
    return pps[:1] + bits.escape(w.rbsp())


def run_second_chroma_offset_case(work, name):
    """Cb and Cr with different quantiser offsets, which libx264 never writes: the PPS is changed behind it.

    A smaller offset only makes the residual of Cr smaller. The largest one makes it so large that the inverse
    transform needs more than 16 bits, which the standard does not allow: this has to be refused. (ffmpeg 9.1 lets
    the numbers wrap around, shows samples of 4 instead of 255, and reports success.)
    """
    for cabac in (0, 1):
        part = "%s_%d" % (name, cabac)
        _, _, _, nals = make_fixture(work, part, src_pan, (176, 144), 12, "high",
                                     "cabac=%d:8x8dct=1:bframes=1:keyint=6:scenecut=0:crf=12" % cabac)
        sps, pps, aus = group_access_units(nals)
        too_large = [with_second_chroma_offset(n, 12) for n in pps]
        pps = [with_second_chroma_offset(n, -9) for n in pps]
        aus = strip_params(aus)
        h264 = os.path.join(work, part + ".changed.h264")
        with open(h264, "wb") as f:
            for n in sps + pps + [n for au in aus for n in au]:
                f.write(b"\0\0\0\1" + n)
        ref = os.path.join(work, part + ".changed.ref.yuv")
        must(["ffmpeg", "-v", "error", "-y"] + REFERENCE_THREADS + ["-f", "h264", "-i", h264, "-fps_mode", "passthrough",
              "-f", "rawvideo", "-pix_fmt", "yuv420p", ref], "reference decode")
        if compare(ref, os.path.join(work, part + ".ref.yuv"), (176, 144), 12) is None:
            raise SetupError("%s: the changed offset does not change the pictures" % part)
        bundle = os.path.join(work, part + ".changed.bundle")
        times = packet_times(os.path.join(work, part + ".mp4"))
        write_bundle(bundle, sps, pps, aus, times, 15360)
        problem = decode_and_compare(work, part, bundle, ref, (176, 144), 12)
        if problem:
            return "cabac=%d: %s" % (cabac, problem), []
        write_bundle(bundle, sps, too_large, aus, times, 15360)
        r = harness(bundle, os.path.join(work, part + ".out.yuv"), None)
        if r.returncode != 1 or b"error corrupt_file invalid_bitstream " not in r.stdout:
            return "cabac=%d: a transform beyond 16 bits is not refused" % cabac, []
    return None, []


def with_redundant_pic_cnt(nal, sps, count):
    """A slice NAL unit of a Baseline stream by libx264 with redundant_pic_cnt in its header."""
    r = bits.BitReader(nal[1:])
    all_bits = [r.u(1) for _ in range(r.last_one)]
    r = bits.BitReader(nal[1:])
    r.ue(), r.ue(), r.ue()
    r.u(sps["log2_max_frame_num"])
    if nal[0] & 0x1F == 5:
        r.ue()
    if sps["poc_type"] != 2:
        raise SetupError("the stream does not use picture order count type 2")
    w = bits.BitWriter()
    w.bits = all_bits[:r.pos]
    w.ue(count)
    w.bits += all_bits[r.pos:]
    return nal[:1] + bits.escape(w.rbsp())


def run_redundant_case(work, name):
    """Behind the slices of each picture come those of a coarser version of it (redundant coded pictures).

    The first version is the one to show, so the reference is the stream without the second one. ffmpeg 9.1 shows
    neither of them for 10 of the 12 pictures.
    """
    size, frames = (176, 144), 12
    streams = []
    for crf in (20, 45):
        _, _, _, nals = make_fixture(work, "%s_%d" % (name, crf), src_pan, size, frames, "baseline",
                                     "slices=3:ref=1:keyint=6:min-keyint=6:scenecut=0:crf=%d" % crf)
        sps, pps, aus = group_access_units(nals)
        streams.append((sps, pps, [[n for n in au if n[0] & 0x1F in (1, 5)] for au in aus]))
    (sps, pps, aus), (sps_b, _, coarse) = streams
    if sps != sps_b or len(pps) != 1:
        raise SetupError("the two encodes have other sequence parameter sets")
    parsed = bits.parse_sps(sps[0])
    # redundant_pic_cnt_present_flag is the last bit of a PPS of the Baseline profile.
    r = bits.BitReader(pps[0][1:])
    w = bits.BitWriter()
    w.bits = [r.u(1) for _ in range(r.last_one)][:-1] + [1]
    pps = [pps[0][:1] + bits.escape(w.rbsp())]
    if not bits.parse_pps(pps[0])["redundant_pic_cnt"]:
        raise SetupError("the PPS does not announce redundant pictures")
    both = [[with_redundant_pic_cnt(n, parsed, 0) for n in a] + [with_redundant_pic_cnt(n, parsed, 1) for n in b]
            for a, b in zip(aus, coarse)]
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, sps, pps, both, packet_times(os.path.join(work, name + "_20.mp4")), 15360)
    return decode_and_compare(work, name, bundle, os.path.join(work, name + "_20.ref.yuv"), size, frames), []


def run_slice_end_case(work, name):
    """Slices that end before the next one begins, or go on behind its beginning, are damage."""
    for cabac in (0, 1):
        streams = []
        for slices in (1, 3):
            _, _, _, nals = make_fixture(work, "%s_%d_%d" % (name, cabac, slices), src_pan, (176, 144), 2, "main",
                                         "cabac=%d:slices=%d:keyint=1" % (cabac, slices))
            sps, pps, aus = group_access_units(nals)
            streams.append((sps, pps, [[n for n in au if n[0] & 0x1F == 5] for au in aus]))
        (sps, pps, whole), (sps_b, pps_b, parts) = streams
        if sps != sps_b or pps != pps_b or [len(au) for au in whole + parts] != [1, 1, 3, 3]:
            raise SetupError("%s: the encodes differ in more than their slices" % name)
        variants = {
            "complete": parts,
            "one is missing": [parts[0][:1] + parts[0][2:], parts[1]],
            "one goes on": [whole[0] + parts[0][1:], parts[1]],
        }
        for vname, aus in variants.items():
            bundle = os.path.join(work, "%s_%d.bundle" % (name, cabac))
            write_bundle(bundle, sps, pps, aus, [(0, 0), (512, 512)], 15360)
            for workers in WORKER_COUNTS:
                r = harness(bundle, os.path.join(work, name + ".out.yuv"), workers)
                text = r.stdout.decode("utf-8", "replace").strip()
                last = text.splitlines()[-1] if text else ""
                if vname == "complete":
                    is_right = r.returncode == 0
                else:
                    is_right = r.returncode == 1 and last.startswith("error corrupt_file ")
                if not is_right:
                    return "cabac=%d, %s, %s: exit status %d and '%s'" % (
                        cabac, vname, workers_name(workers), r.returncode, last[:200]), []
    return None, []


def run_mbaff(work, name):
    decoder = os.path.join(ROOT, "target", "release", "examples", "h264_interlace_decode")
    for cabac in [0, 1]:
        for order, parity in [("tff", "top"), ("bff", "bottom")]:
            for bframes in [0, 3]:
                tag = "%s-%s-%d-%d" % (name, order, cabac, bframes)
                src = os.path.join(work, tag + ".264")
                out = os.path.join(work, tag + ".yuv")
                params = "%s=1:cabac=%d:bframes=%d:threads=1" % (order, cabac, bframes)
                enc = run(["ffmpeg", "-v", "error", "-xerror", "-f", "lavfi", "-i",
                           "testsrc2=size=176x136:rate=50", "-vf", "tinterlace=interleave_" + parity,
                           "-frames:v", "16", "-c:v", "libx264", "-x264-params", params, "-f", "h264", src])
                if enc.returncode:
                    raise SetupError(enc.stderr.decode(errors="replace"))
                ref = run(["ffmpeg", "-v", "error", "-xerror", "-threads", "1", "-i", src,
                           "-f", "rawvideo", "-"])
                if ref.returncode or len(ref.stdout) != 16 * 176 * 136 * 3 // 2:
                    raise SetupError("incomplete MBAFF reference: " + tag)
                result = run([decoder, src, out])
                if result.returncode:
                    return tag + ": " + result.stderr.decode(errors="replace"), []
                with open(out, "rb") as f:
                    if f.read() != ref.stdout:
                        return tag + ": decoded MBAFF samples differ", []
    return None, []


def run_fields(work, name):
    """Both fields of a frame in one access unit, as a movie should have them."""
    for seed in range(12):
        tag = "%s-%d" % (name, seed)
        s = fields.Fields(seed, bottom_first=seed % 2 == 1, frame_pictures=(0, 0.3, 0.6)[seed % 3], slices=1 + seed % 4,
                          crop=(1, 2, 3, 1) if seed % 4 > 1 else (0, 0, 0, 0))
        sps, pps, aus, times, annexb = s.build()
        h264, ref = os.path.join(work, tag + ".h264"), os.path.join(work, tag + ".ref.yuv")
        with open(h264, "wb") as f:
            f.write(annexb)
        r = must(["ffmpeg", "-v", "warning", "-y"] + REFERENCE_THREADS + ["-f", "h264", "-i", h264, "-fps_mode",
                  "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", ref], "reference decode")
        said = r.stderr.decode("utf-8", "replace").strip()
        if said:
            raise SetupError("%s: ffmpeg does not accept the hand-built stream cleanly:\n%s" % (tag, said[-1500:]))
        bundle = os.path.join(work, tag + ".bundle")
        write_bundle(bundle, [sps], [pps], aus, times, 12800)
        problem = decode_and_compare(work, tag, bundle, ref, s.size(), len(aus))
        if problem:
            return "%s: %s" % (tag, problem), []
        # One field alone is no picture, and two of the same kind, or of two pictures, are none either.
        pairs = [unit for unit in aus[:s.group] if len(unit) == 2 * s.slices]
        for broken, code in [(aus[0][:s.slices], "interlaced_not_supported"), (aus[0][:s.slices] * 2, ""),
                             *((aus[0][:s.slices] + pair[s.slices:], "invalid_bitstream") for pair in pairs[1:])]:
            if len(aus[0]) == s.slices:
                continue
            write_bundle(bundle, [sps], [pps], [broken], times[:1], 12800)
            r = harness(bundle, os.path.join(work, "broken.yuv"), "1")
            if r.returncode == 0 or code not in (r.stdout + r.stderr).decode():
                return tag + ": a picture without its second field: " + (r.stdout + r.stderr).decode()[:200], []
    return None, []


def run_interlaced_movies(work, name):
    """What frame, black, faults and convert do with interlaced movies."""
    folder, (w, h) = pathlib.Path(work), movies.SIZE
    size, png = w * h * 3 // 2, folder / "frame.png"
    plain = {}
    for suffix in ("mp4", "mkv"):
        path = folder / (name + "." + suffix)
        must(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=%dx%d:rate=60" % (w, h), "-vf", "tinterlace=interleave_top",
              "-frames:v", "12", "-c:v", "libx264", "-x264-params", "tff=1:bframes=2", path], "encoding an interlaced movie")
        plain[path] = [int(number * 1000 / 30) / 1000 + 0.01 for number in range(12)]
    # A transport stream has each field in a packet of its own. The movie that remux makes of it has both in one sample.
    s = fields.Fields(3, w // 16, h // 16, bottom_first=True)
    (folder / "fields.h264").write_bytes(s.build()[4])
    must(["ffmpeg", "-v", "error", "-y", "-r", "60", "-i", folder / "fields.h264", "-c", "copy", folder / "fields.ts"], "writing a transport stream")
    movies.program("remux", folder / "fields.ts", "--output", folder / "fields.mp4", "--overwrite")
    # ffmpeg gives 1/60 s to each packet, so to a frame that is coded as a whole as well.
    begins = [sum(len(unit) // s.slices for unit in s.aus[:number]) / 60 for number in range(12)]
    for path in (folder / "fields.ts", folder / "fields.mp4"):
        plain[path] = [begin + 0.005 for begin in begins]
    kinds = set()
    for path, times in plain.items():
        pictures = movies.decoded(folder / "fields.h264" if path.stem == "fields" else path, "yuv420p", "-threads", "1")
        if len(pictures) != len(times) * size:
            raise SetupError("%s: ffmpeg shows %d bytes" % (path.name, len(pictures)))
        for number, time in enumerate(times):
            report = movies.program("frame", path, "--time", "%.6f" % time, "--output", png, "--overwrite")["frame"]
            # A frame that is coded as a whole has the colours of one, unless it says that its fields have an order.
            wanted = movies.shown(pictures[number * size:][:size], 8, movies.BT601, report["is_interlaced"])
            if movies.decoded(png, "rgb24") != wanted:
                return "%s: picture %d differs" % (path.name, number), []
            whole = path.stem == "fields" and len(s.aus[number]) == s.slices
            kinds.add((whole, whole and s.is_one_moment(number)))
            if report["is_interlaced"] == (whole and s.is_one_moment(number)):
                return "%s: picture %d: is_interlaced is %s" % (path.name, number, report["is_interlaced"]), []
        if movies.program("black", path, "--min-duration", "0.1")["summary"]["examined_frames"] == 0:
            return path.name + ": black examined nothing", []
        if movies.program("faults", path, "--min-duration", "0.1")["not_examined"]:
            return path.name + ": faults did not examine it", []
        movies.check_refused(path, "interlaced_not_supported", folder, "convert")
    if len(kinds) != 3:
        raise SetupError("the stream has not every kind of picture: %s" % kinds)
    # ffmpeg writes each field as a sample of its own.
    must(["ffmpeg", "-v", "error", "-y", "-r", "60", "-i", folder / "fields.h264", "-c", "copy", folder / "apart.mp4"], "writing single fields")
    movies.check_refused(folder / "apart.mp4", "interlaced_not_supported", folder, "frame", "convert")
    return None, []


EXTRA_CASES = {
    "mbaff": run_mbaff,
    "fields": run_fields,
    "interlaced_movies": run_interlaced_movies,
    "idr_chunks_param_change": run_param_change_case,
    "idr_chunks_damaged": run_damaged_case,
    "second_chroma_qp_offset": run_second_chroma_offset_case,
    "slice_end": run_slice_end_case,
    "redundant_pictures": run_redundant_case,
}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-k", default="", help="run only cases whose name contains this text")
    ap.add_argument("--keep", action="store_true", help="keep the work directory")
    args = ap.parse_args()

    for tool in ("cargo", "ffmpeg", "ffprobe"):
        if shutil.which(tool) is None:
            print("cannot run: %s not found" % tool)
            return 2
    enc = run(["ffmpeg", "-hide_banner", "-encoders"]).stdout.decode("utf-8", "replace")
    if "libx264" not in enc:
        print("cannot run: this ffmpeg has no libx264 encoder")
        return 2
    b = run(["cargo", "build", "--release", "--example", "h264_bundle_decode",
             "--example", "h264_interlace_decode"], cwd=ROOT)
    if b.returncode != 0:
        print("cannot run: building the harness failed\n" + b.stderr.decode("utf-8", "replace")[-3000:])
        return 2

    for case in CASES:
        if case[0] not in NEEDS:
            print("cannot run: case %s has no entry in NEEDS" % case[0])
            return 2

    work = tempfile.mkdtemp(prefix="omva-h264-")
    passed, failed, unchecked_cases = 0, 0, 0
    try:
        for case in CASES + [(name,) for name in list(synth.SCENARIOS) + list(synth.ERROR_SCENARIOS) + list(EXTRA_CASES)]:
            if args.k not in case[0]:
                continue
            try:
                if case[0] in EXTRA_CASES:
                    problem, unchecked = EXTRA_CASES[case[0]](work, case[0])
                elif case[0] in synth.ERROR_SCENARIOS:
                    problem, unchecked = run_error_case(work, case[0])
                elif case[0] in synth.SCENARIOS:
                    problem, unchecked = run_synth_case(work, case[0])
                else:
                    problem, unchecked = run_case(work, case)
            except (SetupError, synth.SynthError) as e:
                print("cannot run case %s: %s" % (case[0], e))
                return 2
            note = ""
            if unchecked:
                unchecked_cases += 1
                note = "  (presence not checked: %s)" % " ".join(unchecked)
            if problem is None:
                passed += 1
                print("PASS  %s%s" % (case[0], note))
            else:
                failed += 1
                print("FAIL  %s: %s%s" % (case[0], problem, note))
    finally:
        if args.keep:
            print("work directory: %s" % work)
        else:
            shutil.rmtree(work, ignore_errors=True)
    print("%d passed, %d failed" % (passed, failed))
    if unchecked_cases:
        print("%d cases: ffmpeg's mb_type dump was not understood, so macroblock-level tools were not checked for presence"
              % unchecked_cases)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
