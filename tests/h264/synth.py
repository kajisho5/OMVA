"""Hand-built H.264 streams for the coding tools libx264 never emits.

libx264 does not produce picture order count type 1, long-term reference
pictures, most memory management control operations, explicit weighted
bi-prediction, direct_8x8_inference_flag = 0 or disable_deblocking_filter_idc
= 2. This module writes such streams directly, bit by bit.

The streams are CAVLC, 4:2:0, frame macroblocks, and carry no residual: an
IDR picture made of I_PCM macroblocks gives the content, and every later
picture is built from inter prediction alone (plus I_PCM macroblocks here
and there). That is enough to exercise everything between the slice header
and the prediction samples: picture order count, reference marking,
reference list construction and modification, motion vector prediction,
skip and direct modes, weighted prediction and the deblocking filter.

A small model of the decoded picture buffer runs alongside the writer so
that the stream stays valid: reference indices always point at pictures
that exist, marking operations name pictures that are there, and temporal
direct prediction is used only when the co-located picture's references are
still in list 0. The model also yields the output order, from which the
presentation times of the bundle are taken.

Two things are kept out of the streams because ffmpeg, the reference of the
comparison, does not follow the standard there (ffmpeg 6.1.1):

* temporal direct prediction from a co-located picture whose slices used
  different reference lists (ffmpeg keeps one list per picture);
* picture-order-count-dependent derivations (initial B lists, temporal
  direct, implicit weights) that involve the picture carrying
  memory_management_control_operation 5.

The backend implements both as the standard words them; they are not
verified by this test.

ERROR_SCENARIOS holds sequences the backend must refuse, with the error it
must report.
"""

import math
import random

import bits

# sub_mb_type -> number of motion vectors, for P and for B macroblocks.
P_SUB_MVS = (1, 2, 2, 4)
# B sub_mb_type -> (uses list 0, uses list 1, number of motion vectors); 0 is direct.
B_SUB = (
    None,
    (1, 0, 1), (0, 1, 1), (1, 1, 1),
    (1, 0, 2), (1, 0, 2), (0, 1, 2), (0, 1, 2), (1, 1, 2), (1, 1, 2),
    (1, 0, 4), (0, 1, 4), (1, 1, 4),
)
# B mb_type 4..21 -> prediction of the two partitions ("0" list 0, "1" list 1, "b" both).
B_TWO_PART = ("00", "11", "01", "10", "0b", "1b", "b0", "b1", "bb")


class SynthError(Exception):
    pass


class Ref:
    """A reference frame in the model of the decoded picture buffer."""

    def __init__(self, idx, frame_num, poc):
        self.idx = idx            # position in decoding order
        self.frame_num = frame_num
        self.poc = poc
        self.long_idx = None      # LongTermFrameIdx, None for a short-term frame
        self.used = set()         # frames this one referenced
        self.uniform = True       # all its slices used the same reference lists


class Synth:
    def __init__(self, seed, mb_w, mb_h, **opt):
        self.rng = random.Random(seed)
        self.mb_w, self.mb_h = mb_w, mb_h
        o = dict(
            poc_type=0, log2_max_frame_num=4, log2_max_poc_lsb=6,
            poc1_cycle=(4, 8), poc1_non_ref=-4, poc1_top_to_bottom=-1,
            max_refs=4, direct8x8=1, gaps=0,
            num_ref_default=(1, 1), weighted_pred=0, weighted_bipred=0,
            init_qp=26, chroma_qp_offset=0,
            # per-picture choices
            qp=(40, 51), deblock=((0, 0, 0),), max_slices=1,
            p_override=0.5, p_mod=0.0, full_mod=False, p_mmco=0.0, p_temporal=0.5,
            p_skip=0.2, p_pcm=0.0, p_direct=0.15, p_sub=0.3, mv_range=8, p_far=0.03,
        )
        unknown = set(opt) - set(o)
        if unknown:
            raise SynthError("unknown options: %s" % sorted(unknown))
        o.update(opt)
        self.o = o
        self.max_fn = 1 << o["log2_max_frame_num"]
        self.max_lsb = 1 << o["log2_max_poc_lsb"]
        self.dpb = []
        self.max_long = None      # MaxLongTermFrameIdx, None = "no long-term frame indices"
        self.prev_ref_frame_num = 0
        self.prev_frame_num = 0
        self.prev_frame_num_offset = 0
        self.prev_poc_msb = 0
        self.prev_poc_lsb = 0
        self.prev_was_reset = False
        self.aus = []
        self.order = []           # (segment, poc after the picture, decoding index)
        self.segment = 0
        self.idr_count = 0

    # ------------------------------------------------------------------
    # Parameter sets
    # ------------------------------------------------------------------

    def reorder_frames(self):
        """Largest number of frames that precede a frame in decoding order and follow it in output order."""
        worst = 0
        for seg, poc, idx in self.order:
            n = sum(1 for s2, p2, i2 in self.order if i2 < idx and (s2, p2) > (seg, poc))
            worst = max(worst, n)
        return worst

    def sps(self):
        o = self.o
        w = bits.BitWriter()
        w.u(8, 77)                # Main profile
        w.u(8, 0x40)              # constraint_set1_flag
        w.u(8, 21)                # level 2.1: sub-8x8 bi-prediction and direct_8x8_inference_flag 0 are allowed
        w.ue(0)
        w.ue(o["log2_max_frame_num"] - 4)
        w.ue(o["poc_type"])
        if o["poc_type"] == 0:
            w.ue(o["log2_max_poc_lsb"] - 4)
        elif o["poc_type"] == 1:
            w.u(1, 0)             # delta_pic_order_always_zero_flag
            w.se(o["poc1_non_ref"])
            w.se(o["poc1_top_to_bottom"])
            w.ue(len(o["poc1_cycle"]))
            for v in o["poc1_cycle"]:
                w.se(v)
        w.ue(o["max_refs"])
        w.u(1, o["gaps"])
        w.ue(self.mb_w - 1)
        w.ue(self.mb_h - 1)
        w.u(1, 1)                 # frame_mbs_only_flag
        w.u(1, o["direct8x8"])
        w.u(1, 0)                 # frame_cropping_flag
        w.u(1, 1)                 # vui_parameters_present_flag
        for _ in range(8):        # aspect ratio, overscan, video signal, chroma loc, timing, 2x hrd, pic_struct
            w.u(1, 0)
        w.u(1, 1)                 # bitstream_restriction_flag
        w.u(1, 1)                 # motion_vectors_over_pic_boundaries_flag
        w.ue(0)
        w.ue(0)
        w.ue(16)
        w.ue(16)
        reorder = self.reorder_frames()
        w.ue(reorder)
        w.ue(min(16, max(o["max_refs"], reorder + 1) + 1))
        return w.nal(3, 7)

    def pps(self):
        o = self.o
        w = bits.BitWriter()
        w.ue(0)
        w.ue(0)
        w.u(1, 0)                 # entropy_coding_mode_flag: CAVLC
        w.u(1, 0)                 # bottom_field_pic_order_in_frame_present_flag
        w.ue(0)                   # num_slice_groups_minus1
        w.ue(o["num_ref_default"][0] - 1)
        w.ue(o["num_ref_default"][1] - 1)
        w.u(1, o["weighted_pred"])
        w.u(2, o["weighted_bipred"])
        w.se(o["init_qp"] - 26)
        w.se(0)
        w.se(o["chroma_qp_offset"])
        w.u(1, 1)                 # deblocking_filter_control_present_flag
        w.u(1, 0)                 # constrained_intra_pred_flag
        w.u(1, 0)                 # redundant_pic_cnt_present_flag
        return w.nal(3, 8)

    # ------------------------------------------------------------------
    # Picture order count and picture numbers (8.2.1, 8.2.4.1)
    # ------------------------------------------------------------------

    def frame_num_offset(self, idr, frame_num):
        if idr:
            return 0
        if self.prev_frame_num > frame_num:
            return self.prev_frame_num_offset + self.max_fn
        return self.prev_frame_num_offset

    def poc_syntax(self, idr, ref, frame_num, want):
        """Return (syntax value, resulting PicOrderCnt of the frame)."""
        o = self.o
        t = o["poc_type"]
        if t == 0:
            lsb = want % self.max_lsb
            prev_msb, prev_lsb = (0, 0) if idr else (self.prev_poc_msb, self.prev_poc_lsb)
            if lsb < prev_lsb and prev_lsb - lsb >= self.max_lsb // 2:
                msb = prev_msb + self.max_lsb
            elif lsb > prev_lsb and lsb - prev_lsb > self.max_lsb // 2:
                msb = prev_msb - self.max_lsb
            else:
                msb = prev_msb
            if msb + lsb != want:
                raise SynthError("picture order count %d cannot be coded after %d" % (want, prev_msb + prev_lsb))
            return lsb, want, (msb, lsb)
        off = self.frame_num_offset(idr, frame_num)
        if t == 2:
            poc = 0 if idr else 2 * (off + frame_num) - (0 if ref else 1)
            return None, poc, None
        cycle = o["poc1_cycle"]
        abs_fn = off + frame_num if cycle else 0
        if not ref and abs_fn > 0:
            abs_fn -= 1
        expected = 0
        if abs_fn > 0:
            cnt, pos = divmod(abs_fn - 1, len(cycle))
            expected = cnt * sum(cycle) + sum(cycle[:pos + 1])
        if not ref:
            expected += o["poc1_non_ref"]
        # The frame's PicOrderCnt is the smaller of top and bottom.
        shift = min(0, o["poc1_top_to_bottom"])
        delta = want - shift - expected
        return delta, want, None

    def picnum(self, r, frame_num):
        return r.frame_num if r.frame_num <= frame_num else r.frame_num - self.max_fn

    def init_lists(self, kind, poc, frame_num):
        shorts = [r for r in self.dpb if r.long_idx is None]
        longs = sorted((r for r in self.dpb if r.long_idx is not None), key=lambda r: r.long_idx)
        if kind == "P":
            return sorted(shorts, key=lambda r: -self.picnum(r, frame_num)) + longs, []
        past = sorted((r for r in shorts if r.poc < poc), key=lambda r: -r.poc)
        future = sorted((r for r in shorts if r.poc > poc), key=lambda r: r.poc)
        if len(past) + len(future) != len(shorts):
            raise SynthError("a reference has the picture order count of the current picture")
        l0 = past + future + longs
        l1 = future + past + longs
        if len(l1) > 1 and l1 == l0:
            l1[0], l1[1] = l1[1], l1[0]
        return l0, l1

    def modify(self, init, active, frame_num, targets):
        """Apply a list modification that moves `targets` to the front. Return (syntax ops, final list)."""
        lst = init[:active]
        ops = []
        pred = frame_num
        for pos, t in enumerate(targets):
            if t.long_idx is None:
                pn = self.picnum(t, frame_num)
                n = pn if pn >= 0 else pn + self.max_fn
                if n < pred and self.rng.random() < 0.8:
                    ops.append((0, pred - n - 1))
                elif n < pred:
                    ops.append((1, n - pred + self.max_fn - 1))
                elif n > pred:
                    ops.append((1, n - pred - 1))
                else:
                    ops.append((0, self.max_fn - 1))
                pred = n
            else:
                ops.append((2, t.long_idx))
            lst = lst[:pos] + [t] + [x for x in lst[pos:] if x is not t]
        return ops, lst[:active]

    # ------------------------------------------------------------------
    # Reference marking (8.2.5)
    # ------------------------------------------------------------------

    def auto_mmco(self, frame_num):
        """Pick a valid set of memory management control operations and apply it to the model."""
        rng = self.rng
        ops = []

        def shorts():
            return [r for r in self.dpb if r.long_idx is None]

        def longs():
            return [r for r in self.dpb if r.long_idx is not None]

        def free_long(idx, keep=None):
            for r in longs():
                if r.long_idx == idx and r is not keep:
                    self.dpb.remove(r)

        if self.max_long is None or rng.random() < 0.15:
            n = rng.randint(1, 3) if self.max_long is None else rng.randint(0, 3)
            ops.append((4, n))
            for r in longs():
                if r.long_idx >= n:
                    self.dpb.remove(r)
            self.max_long = n - 1 if n > 0 else None
        if shorts() and rng.random() < 0.3:
            r = rng.choice(shorts())
            ops.append((1, frame_num - self.picnum(r, frame_num) - 1))
            self.dpb.remove(r)
        if longs() and rng.random() < 0.3:
            r = rng.choice(longs())
            ops.append((2, r.long_idx))
            self.dpb.remove(r)
        if self.max_long is not None and shorts() and rng.random() < 0.45:
            r = rng.choice(shorts())
            idx = rng.randint(0, self.max_long)
            free_long(idx)
            ops.append((3, frame_num - self.picnum(r, frame_num) - 1, idx))
            r.long_idx = idx
        cur_long = None
        if self.max_long is not None and rng.random() < 0.25:
            cur_long = rng.randint(0, self.max_long)
            free_long(cur_long)
            ops.append((6, cur_long))
        while len(self.dpb) + 1 > self.o["max_refs"]:
            if shorts():
                r = min(shorts(), key=lambda r: self.picnum(r, frame_num))
                ops.append((1, frame_num - self.picnum(r, frame_num) - 1))
            else:
                r = rng.choice(longs())
                ops.append((2, r.long_idx))
            self.dpb.remove(r)
        return ops, cur_long

    # ------------------------------------------------------------------
    # Content
    # ------------------------------------------------------------------

    def sample(self, plane, x, y, t):
        if plane == 0:
            v = 128 + 60 * math.sin((x + 3 * t) / 9.0) + 40 * math.cos((y - 2 * t) / 7.0)
        elif plane == 1:
            v = 128 + 50 * math.sin((x + y + t) / 6.0)
        else:
            v = 128 + 50 * math.cos((x - y - 2 * t) / 5.0)
        v += self.rng.randint(-2, 2)
        return max(1, min(254, int(round(v))))

    def pcm(self, w, mb_addr, t):
        mx, my = mb_addr % self.mb_w, mb_addr // self.mb_w
        w.align_zero()
        w.raw(bytes(self.sample(0, mx * 16 + x, my * 16 + y, t) for y in range(16) for x in range(16)))
        for plane in (1, 2):
            w.raw(bytes(self.sample(plane, mx * 8 + x, my * 8 + y, t) for y in range(8) for x in range(8)))

    # ------------------------------------------------------------------
    # Slice data (7.3.4, 7.3.5), CAVLC, no residual
    # ------------------------------------------------------------------

    def mvd(self, w):
        rng = self.rng
        for _ in range(2):
            if rng.random() < self.o["p_far"]:
                w.se(rng.randint(-60, 60))
            elif rng.random() < 0.2:
                w.se(0)
            else:
                w.se(rng.randint(-self.o["mv_range"], self.o["mv_range"]))

    def ref_idx(self, w, n):
        if n > 1:
            w.te(self.rng.randrange(n), n - 1)

    def p_macroblock(self, w, n0):
        rng = self.rng
        if rng.random() < self.o["p_sub"]:
            w.ue(3)                                   # P_8x8
            subs = [rng.randrange(4) for _ in range(4)]
            for s in subs:
                w.ue(s)
            for _ in range(4):
                self.ref_idx(w, n0)
            for s in subs:
                for _ in range(P_SUB_MVS[s]):
                    self.mvd(w)
        else:
            t = rng.randrange(3)                      # P_L0_16x16, P_L0_L0_16x8, P_L0_L0_8x16
            parts = 1 if t == 0 else 2
            w.ue(t)
            for _ in range(parts):
                self.ref_idx(w, n0)
            for _ in range(parts):
                self.mvd(w)
        w.ue(0)                                       # coded_block_pattern 0 (inter)

    def b_macroblock(self, w, n0, n1):
        rng = self.rng
        r = rng.random()
        if r < self.o["p_direct"]:
            w.ue(0)                                   # B_Direct_16x16
        elif r < self.o["p_direct"] + self.o["p_sub"]:
            w.ue(22)                                  # B_8x8
            subs = [rng.randrange(13) for _ in range(4)]
            for s in subs:
                w.ue(s)
            for s in subs:
                if s and B_SUB[s][0]:
                    self.ref_idx(w, n0)
            for s in subs:
                if s and B_SUB[s][1]:
                    self.ref_idx(w, n1)
            for s in subs:
                if s and B_SUB[s][0]:
                    for _ in range(B_SUB[s][2]):
                        self.mvd(w)
            for s in subs:
                if s and B_SUB[s][1]:
                    for _ in range(B_SUB[s][2]):
                        self.mvd(w)
        else:
            t = rng.randint(1, 21)
            w.ue(t)
            if t <= 3:
                modes = ("0", "1", "b")[t - 1]
            else:
                modes = B_TWO_PART[(t - 4) // 2]
            for m in modes:
                if m in "0b":
                    self.ref_idx(w, n0)
            for m in modes:
                if m in "1b":
                    self.ref_idx(w, n1)
            for m in modes:
                if m in "0b":
                    self.mvd(w)
            for m in modes:
                if m in "1b":
                    self.mvd(w)
        w.ue(0)                                       # coded_block_pattern 0 (inter)

    def slice_data(self, w, kind, first, count, n0, n1, t):
        rng = self.rng
        if kind == "I":
            for a in range(first, first + count):
                w.ue(25)                              # I_PCM
                self.pcm(w, a, t)
            return
        run = 0
        for a in range(first, first + count):
            r = rng.random()
            if r < self.o["p_skip"]:
                run += 1
                continue
            w.ue(run)
            run = 0
            if r < self.o["p_skip"] + self.o["p_pcm"]:
                w.ue(30 if kind == "P" else 48)       # I_PCM inside a P or B slice
                self.pcm(w, a, t)
            elif kind == "P":
                self.p_macroblock(w, n0)
            else:
                self.b_macroblock(w, n0, n1)
        if run:
            w.ue(run)

    # ------------------------------------------------------------------
    # One picture
    # ------------------------------------------------------------------

    def weight_table(self, w, kind, n0, n1):
        rng = self.rng
        # With a denominator of 7 the default weight is 128 and no bi-predictive pair may use it.
        w.ue(rng.randint(0, 7 if kind == "P" else 6))
        w.ue(rng.randint(0, 7 if kind == "P" else 6))
        for n in ((n0,) if kind == "P" else (n0, n1)):
            for _ in range(n):
                for comps in (1, 2):
                    flag = 1 if rng.random() < 0.7 else 0
                    w.u(1, flag)
                    if flag:
                        for _ in range(comps):
                            w.se(rng.randint(-32, 63))
                            w.se(rng.randint(-20, 20))

    def add(self, kind, poc=None, ref=True, idr=False, idr_long=False, mmco="auto", force_active=None):
        """Append one coded frame. `kind` is "I", "P" or "B"."""
        o = self.o
        rng = self.rng
        idx = len(self.aus)
        if idr:
            frame_num = 0
        else:
            frame_num = (self.prev_ref_frame_num + 1) % self.max_fn
        poc_field, poc, poc_state = self.poc_syntax(idr, ref, frame_num, poc)
        if idr:
            self.dpb = []
            self.segment += 1
        cur = Ref(idx, frame_num, poc)

        # Marking is decided first (it is written in the slice header) on a copy of the state
        # that the slices do not see: they predict from the pictures present before marking.
        before = list(self.dpb)
        long_before = {r: r.long_idx for r in before}
        marking = None
        if ref and not idr:
            if mmco == "reset":
                marking = ([(5,)], None)
            else:
                full = len(self.dpb) >= o["max_refs"]
                no_short = not any(r.long_idx is None for r in self.dpb)
                adaptive = isinstance(mmco, list) or rng.random() < o["p_mmco"] or (full and no_short)
                if isinstance(mmco, list):
                    marking = (mmco, None)
                elif adaptive:
                    max_long_before = self.max_long
                    marking = self.auto_mmco(frame_num)
                    self._after = (list(self.dpb), {r: r.long_idx for r in self.dpb}, self.max_long)
                    self.dpb = before
                    for r, v in long_before.items():
                        r.long_idx = v
                    self.max_long = max_long_before

        qp = rng.randint(*o["qp"])
        n_slices = 1 if kind == "I" and idr else rng.randint(1, o["max_slices"])
        total = self.mb_w * self.mb_h
        cuts = sorted(rng.sample(range(1, total), n_slices - 1)) if n_slices > 1 else []
        bounds = [0] + cuts + [total]
        nals = []
        slice_lists = []
        for s in range(n_slices):
            first, count = bounds[s], bounds[s + 1] - bounds[s]
            w = bits.BitWriter()
            w.ue(first)
            w.ue({"P": 0, "B": 1, "I": 2}[kind] + (5 if n_slices == 1 else 0))
            w.ue(0)
            w.u(o["log2_max_frame_num"], frame_num)
            if idr:
                w.ue(self.idr_count % 4)
            if o["poc_type"] == 0:
                w.u(o["log2_max_poc_lsb"], poc_field)
            elif o["poc_type"] == 1:
                w.se(poc_field)
            n0 = n1 = 0
            if kind != "I":
                l0, l1 = self.init_lists(kind, poc, frame_num)
                avail = len(l0)
                if avail == 0:
                    raise SynthError("no reference picture for a %s slice" % kind)
                d0, d1 = o["num_ref_default"]
                if force_active is not None:
                    n0, n1 = force_active, (force_active if kind == "B" else 0)
                elif d0 > avail or (kind == "B" and d1 > avail) or rng.random() < o["p_override"]:
                    n0 = rng.randint(1, avail)
                    n1 = rng.randint(1, avail) if kind == "B" else 0
                else:
                    n0, n1 = d0, (d1 if kind == "B" else 0)
                ops0, ops1 = [], []
                f0, f1 = l0[:n0], l1[:n1]
                if o["full_mod"]:
                    # Every entry is named by a modification, so the lists do not depend on the initial order.
                    ops0, f0 = self.modify(l0, n0, frame_num, rng.sample(self.dpb, n0))
                    if kind == "B":
                        ops1, f1 = self.modify(l1, n1, frame_num, rng.sample(self.dpb, n1))
                else:
                    if rng.random() < o["p_mod"]:
                        ops0, f0 = self.modify(l0, n0, frame_num,
                                               rng.sample(self.dpb, rng.randint(1, min(n0, avail))))
                    if kind == "B" and rng.random() < o["p_mod"]:
                        ops1, f1 = self.modify(l1, n1, frame_num,
                                               rng.sample(self.dpb, rng.randint(1, min(n1, avail))))
                spatial = 1
                if kind == "B":
                    col = f1[0]
                    in_l0 = set(f0)
                    unique = len({r.frame_num for r in f0}) == len(in_l0)
                    if col.uniform and col.used <= in_l0 and unique and rng.random() < o["p_temporal"]:
                        spatial = 0
                    w.u(1, spatial)
                override = (n0, n1) != (d0, d1 if kind == "B" else 0)
                w.u(1, 1 if override else 0)
                if override:
                    w.ue(n0 - 1)
                    if kind == "B":
                        w.ue(n1 - 1)
                for ops in ((ops0,) if kind == "P" else (ops0, ops1)):
                    w.u(1, 1 if ops else 0)
                    if ops:
                        for op, val in ops:
                            w.ue(op)
                            w.ue(val)
                        w.ue(3)
                if (kind == "P" and o["weighted_pred"]) or (kind == "B" and o["weighted_bipred"] == 1):
                    self.weight_table(w, kind, n0, n1)
                cur.used |= {r for r in f0 + f1 if r is not None}
                slice_lists.append((tuple(f0), tuple(f1)))
            if ref:
                if idr:
                    w.u(1, 0)                         # no_output_of_prior_pics_flag
                    w.u(1, 1 if idr_long else 0)
                else:
                    w.u(1, 1 if marking else 0)
                    if marking:
                        for op in marking[0]:
                            for v in op:
                                w.ue(v)
                        w.ue(0)
            w.se(qp - o["init_qp"])
            idc, a, b = rng.choice(o["deblock"])
            w.ue(idc)
            if idc != 1:
                w.se(a)
                w.se(b)
            self.slice_data(w, kind, first, count, n0, n1, idx)
            nals.append(w.nal((3 if idr else 2) if ref else 0, 5 if idr else 1))
        self.aus.append(nals)
        cur.uniform = len(set(slice_lists)) <= 1

        # Marking and the state the next picture is derived from.
        reset = bool(marking and marking[0] == [(5,)])
        if idr:
            self.idr_count += 1
            self.dpb = [cur]
            cur.long_idx = 0 if idr_long else None
            self.max_long = 0 if idr_long else None
        elif ref:
            if reset:
                self.dpb = [cur]
                self.max_long = None
                self.segment += 1
                cur.frame_num = 0
                cur.poc = 0
            elif marking and isinstance(mmco, list):
                raise SynthError("explicit marking lists are not modelled")
            elif marking:
                self.dpb, longs, self.max_long = self._after
                for r, v in longs.items():
                    r.long_idx = v
                cur.long_idx = marking[1]
                self.dpb.append(cur)
            else:
                if len(self.dpb) >= o["max_refs"]:
                    shorts = [r for r in self.dpb if r.long_idx is None]
                    self.dpb.remove(min(shorts, key=lambda r: self.picnum(r, frame_num)))
                self.dpb.append(cur)
        self.order.append((self.segment, cur.poc, idx))
        self.prev_frame_num_offset = 0 if reset else self.frame_num_offset(idr, frame_num)
        self.prev_frame_num = 0 if reset else frame_num
        if ref:
            self.prev_ref_frame_num = 0 if reset else frame_num
            if o["poc_type"] == 0:
                self.prev_poc_msb, self.prev_poc_lsb = (0, 0) if reset else poc_state
        return cur

    # ------------------------------------------------------------------
    # Result
    # ------------------------------------------------------------------

    def build(self):
        """Return (sps, pps, access units, [(pts, dts)], Annex B bytes)."""
        sps, pps = self.sps(), self.pps()
        rank = {idx: n for n, (_, _, idx) in enumerate(sorted(self.order))}
        times = [(rank[i] * 512, i * 512) for i in range(len(self.aus))]
        sc = b"\x00\x00\x00\x01"
        annexb = sc + sps + sc + pps + b"".join(sc + n for au in self.aus for n in au)
        return sps, pps, self.aus, times, annexb


# --------------------------------------------------------------------------
# Scenarios
# --------------------------------------------------------------------------

def ippp(s, n):
    s.add("I", 0, idr=True)
    for k in range(1, n):
        s.add("P", 2 * k)


def ipbb(s, groups, step=6, idr_long=False):
    """I P b b P b b ...: the b pictures are not used for reference."""
    s.add("I", 0, idr=True, idr_long=idr_long)
    for k in range(1, groups + 1):
        s.add("P", step * k)
        s.add("B", step * k - 4, ref=False)
        s.add("B", step * k - 2, ref=False)


def pyramid(s, groups, idr_long=False):
    """I P B b b P B b b ...: the middle B is a reference."""
    s.add("I", 0, idr=True, idr_long=idr_long)
    for k in range(1, groups + 1):
        s.add("P", 8 * k)
        s.add("B", 8 * k - 4)
        s.add("B", 8 * k - 6, ref=False)
        s.add("B", 8 * k - 2, ref=False)


def poc_type_1():
    s = Synth(101, 8, 6, poc_type=1, max_refs=3, weighted_bipred=2, num_ref_default=(2, 1), max_slices=2)
    ipbb(s, 19)                   # 20 reference frames: frame_num wraps at 16
    return s


def poc_type_1_pyramid():
    s = Synth(102, 8, 6, poc_type=1, poc1_cycle=(8,), poc1_non_ref=-2, poc1_top_to_bottom=1, max_refs=4,
              weighted_bipred=2, num_ref_default=(2, 2))
    pyramid(s, 10)
    return s


def poc_type_2():
    s = Synth(103, 8, 6, poc_type=2, max_refs=3, num_ref_default=(3, 1), p_mod=0.4, max_slices=3)
    s.add("I", None, idr=True)
    for k in range(1, 40):
        s.add("P", None, ref=(k % 3 != 0))            # every third picture is not a reference
    return s


def long_term_p():
    s = Synth(104, 8, 6, max_refs=5, num_ref_default=(2, 1), p_mod=0.6, p_mmco=0.7, max_slices=2,
              log2_max_poc_lsb=4)
    s.add("I", 0, idr=True, idr_long=True)
    for k in range(1, 60):
        s.add("P", 2 * k)
    return s


def long_term_b():
    s = Synth(105, 8, 6, max_refs=6, num_ref_default=(2, 2), p_mod=0.6, p_mmco=0.6, weighted_bipred=2,
              log2_max_poc_lsb=5)
    pyramid(s, 14, idr_long=True)
    return s


def long_term_b_default_weights():
    s = Synth(106, 8, 6, max_refs=5, num_ref_default=(1, 1), p_mod=0.5, p_mmco=0.6, max_slices=2)
    ipbb(s, 16)
    return s


def weighted_explicit():
    s = Synth(107, 8, 6, max_refs=4, num_ref_default=(2, 2), weighted_pred=1, weighted_bipred=1, p_mod=0.3,
              max_slices=2)
    pyramid(s, 10)
    return s


def direct_8x8_inference_0():
    s = Synth(108, 8, 6, max_refs=4, direct8x8=0, num_ref_default=(2, 1), p_direct=0.3, p_skip=0.3, p_sub=0.5,
              p_pcm=0.04)
    pyramid(s, 10)
    return s


def direct_8x8_inference_0_implicit():
    s = Synth(109, 8, 6, max_refs=3, direct8x8=0, num_ref_default=(1, 1), weighted_bipred=2, p_direct=0.3,
              p_skip=0.3, p_sub=0.5, max_slices=2)
    ipbb(s, 12)
    return s


def pcm_deblock():
    s = Synth(110, 8, 6, max_refs=3, num_ref_default=(2, 1), p_pcm=0.2, chroma_qp_offset=5, qp=(44, 51),
              deblock=((0, 0, 0), (0, 3, -2), (0, -4, 6)), max_slices=2)
    ipbb(s, 10)
    return s


def deblock_idc_2():
    s = Synth(111, 8, 6, max_refs=3, num_ref_default=(2, 1), p_pcm=0.08, qp=(40, 51),
              deblock=((2, 0, 0), (2, 2, 2), (0, 0, 0), (1, 0, 0)), max_slices=4, p_mod=0.3)
    pyramid(s, 8)
    return s


def mmco5_p():
    s = Synth(112, 8, 6, max_refs=3, num_ref_default=(2, 1), max_slices=2)
    s.add("I", 0, idr=True)
    poc = 0
    for k in range(1, 30):
        poc += 2
        if k in (9, 20):
            s.add("P", poc, mmco="reset")
            poc = 0
        else:
            s.add("P", poc)
    return s


def mmco5_b():
    # After memory_management_control_operation 5 the picture that carried it
    # has picture order count 0 (8.2.1). ffmpeg 6.1.1 orders that picture
    # differently in everything derived from picture order counts (initial B
    # lists, temporal direct, implicit weights), so here every list entry is
    # named by a modification and neither of the other two tools is used.
    s = Synth(113, 8, 6, max_refs=3, num_ref_default=(2, 1), full_mod=True, p_temporal=0.0, max_slices=2)
    s.add("I", 0, idr=True)
    base = 0
    for k in range(1, 13):
        if k in (4, 9):
            s.add("P", base + 6, mmco="reset")
            base = 0
            continue
        s.add("P", base + 6)
        s.add("B", base + 2, ref=False)
        s.add("B", base + 4, ref=False)
        base += 6
    return s


# name -> (builder, feature tags the stream must contain)
SCENARIOS = {
    "synth_poc_type_1": (poc_type_1, "poc_type.1 slice.B weights.implicit direct.spatial direct.temporal multi_slice"),
    "synth_poc_type_1_pyramid": (poc_type_1_pyramid, "poc_type.1 slice.B b_ref direct.temporal weights.implicit"),
    "synth_poc_type_2": (poc_type_2, "poc_type.2 list_mod.0 list_mod.1 multi_slice refs.l0>1"),
    "synth_long_term_p": (long_term_p, "long_term_idr mmco.1 mmco.2 mmco.3 mmco.4 mmco.6 list_mod.0 list_mod.1 list_mod.2"),
    "synth_long_term_b": (long_term_b, "long_term_idr slice.B b_ref mmco.1 mmco.2 mmco.3 mmco.4 mmco.6 list_mod.2 "
                                       "weights.implicit direct.spatial direct.temporal"),
    "synth_long_term_b_plain": (long_term_b_default_weights, "slice.B mmco.3 mmco.4 mmco.6 list_mod.2 direct.spatial "
                                                             "direct.temporal multi_slice"),
    "synth_weighted_explicit": (weighted_explicit, "weights.explicit_b weights.explicit_p slice.B b_ref refs.l0>1 refs.l1>1"),
    "synth_direct_8x8_inference_0": (direct_8x8_inference_0, "direct8x8inf.0 slice.B b_ref direct.spatial direct.temporal "
                                                             "mb.P.P mb.B.d mb.B.D"),
    "synth_direct_8x8_inference_0_implicit": (direct_8x8_inference_0_implicit, "direct8x8inf.0 slice.B weights.implicit "
                                                                               "direct.spatial direct.temporal"),
    "synth_pcm_deblock": (pcm_deblock, "mb.P.P mb.B.P chroma_qp_offset deblock_offsets qp>=40 multi_slice"),
    "synth_deblock_idc_2": (deblock_idc_2, "deblock_idc.2 deblock_idc.0 deblock_idc.1 multi_slice mb.P.P"),
    "synth_mmco5_p": (mmco5_p, "mmco.5 multi_slice"),
    "synth_mmco5_b": (mmco5_b, "mmco.5 slice.B list_mod.0 direct.spatial multi_slice"),
}


# --------------------------------------------------------------------------
# Streams the backend must reject
# --------------------------------------------------------------------------

def _drop(s, index):
    sps, pps, aus, times, _ = s.build()
    del aus[index]
    del times[index]
    return sps, pps, aus, times


def err_non_idr_start():
    s = Synth(201, 8, 6)
    ippp(s, 6)
    return _drop(s, 0)


def err_reference_removed():
    # A reference picture is taken out of the sequence: frame_num jumps by two
    # while gaps_in_frame_num_value_allowed_flag is 0.
    s = Synth(202, 8, 6)
    ippp(s, 8)
    return _drop(s, 3)


def err_absent_reference():
    # The first P picture declares three active references when only one exists.
    s = Synth(203, 8, 6, max_refs=4, p_skip=0.0)
    s.add("I", 0, idr=True)
    s.add("P", 2, force_active=3)
    s.add("P", 4)
    return s.build()[:4]


def err_frame_num_gap_allowed():
    s = Synth(204, 8, 6, gaps=1)
    ippp(s, 8)
    return _drop(s, 3)


# name -> (builder returning (sps, pps, access units, times), expected "category code")
ERROR_SCENARIOS = {
    "synth_err_non_idr_start": (err_non_idr_start, "unsupported_format non_idr_start_not_supported"),
    "synth_err_reference_removed": (err_reference_removed, "corrupt_file invalid_bitstream"),
    "synth_err_absent_reference": (err_absent_reference, "corrupt_file invalid_bitstream"),
    "synth_err_frame_num_gap_allowed": (err_frame_num_gap_allowed, "io_error backend_failure"),
}
