"""Hand-built H.264 streams of field pictures, which libx264 does not write.

Every frame is coded as two fields or as one picture, and both kinds refer to
each other. The streams are CAVLC without residual: I_PCM macroblocks give the
content, and P macroblocks move it. An access unit of `aus` has both fields, as
a sample of an MP4 file has them.
"""

import random

import bits


class Fields:
    def __init__(self, seed, mb_w=5, mb_h=4, bottom_first=False, frames=12, frame_pictures=0.3, slices=2, group=8,
                 crop=(0, 0, 0, 0)):
        self.crop = crop             # left, right, top and bottom, in units of 2x4 samples
        self.rng = random.Random(seed)
        self.mb_w, self.mb_h = mb_w, mb_h    # of a frame; mb_h is even
        self.bottom_first, self.frames, self.slices, self.group = bottom_first, frames, slices, group
        self.frame_pictures = frame_pictures
        self.aus = [self.unit(i) for i in range(frames)]

    def size(self):
        left, right, top, bottom = self.crop
        return self.mb_w * 16 - 2 * (left + right), self.mb_h * 16 - 4 * (top + bottom)

    def sps(self):
        w = bits.BitWriter()
        w.u(8, 77)
        w.u(8, 0)
        w.u(8, 30)
        w.ue(0)
        w.ue(0)                   # log2_max_frame_num_minus4
        w.ue(0)                   # pic_order_cnt_type
        w.ue(2)                   # log2_max_pic_order_cnt_lsb_minus4
        w.ue(2)                   # max_num_ref_frames
        w.u(1, 0)
        w.ue(self.mb_w - 1)
        w.ue(self.mb_h // 2 - 1)
        w.u(1, 0)                 # frame_mbs_only_flag
        w.u(1, 0)                 # mb_adaptive_frame_field_flag
        w.u(1, 1)                 # direct_8x8_inference_flag
        w.u(1, int(any(self.crop)))
        for distance in self.crop if any(self.crop) else ():
            w.ue(distance)
        w.u(1, 1)                 # vui_parameters_present_flag
        for _ in range(8):
            w.u(1, 0)
        w.u(1, 1)                 # bitstream_restriction_flag
        w.u(1, 1)
        w.ue(0)
        w.ue(0)
        w.ue(16)
        w.ue(16)
        w.ue(0)                   # max_num_reorder_frames
        w.ue(2)
        return w.nal(3, 7)

    def pps(self):
        w = bits.BitWriter()
        for _ in range(2):
            w.ue(0)
        w.u(1, 0)                 # CAVLC
        w.u(1, 1)                 # bottom_field_pic_order_in_frame_present_flag
        for _ in range(3):
            w.ue(0)
        w.u(1, 0)
        w.u(2, 0)
        for _ in range(3):
            w.se(0)
        for _ in range(3):
            w.u(1, 0)
        return w.nal(3, 8)

    def unit(self, i):
        """The NAL units of a frame."""
        in_group = i % self.group
        # No B pictures, so the order of decoding is that of showing.
        if in_group and self.rng.random() < self.frame_pictures:
            return self.picture(in_group, None, min(in_group, 2))
        # The second field can refer to the first one, which has taken the place of the
        # older one of two frames.
        refs = [2 * min(in_group, 2), 2 * min(in_group, 1) + 1]
        order = [1, 0] if self.bottom_first else [0, 1]
        return [nal for n, bottom in enumerate(order) for nal in self.picture(in_group, bottom, refs[n], n)]

    def picture(self, number, bottom, refs, n=0):
        rows = self.mb_h if bottom is None else self.mb_h // 2
        count = rows * self.mb_w
        cuts = sorted(self.rng.sample(range(1, count), self.slices - 1))
        idr = number == 0 and n == 0
        return [self.slice(number, bottom, refs, idr, n, first, end - first) for first, end in zip([0] + cuts, cuts + [count])]

    def is_one_moment(self, number):
        """Whether the picture, if it is coded as a whole, states the same place in the order for both fields."""
        return number % self.group % 2 == 1

    def slice(self, number, bottom, refs, idr, n, first, count):
        w, intra = bits.BitWriter(), refs == 0
        w.ue(first)
        w.ue(7 if intra else 5)
        w.ue(0)
        w.u(4, number)
        w.u(1, bottom is not None)
        if bottom is not None:
            w.u(1, bottom)
        if idr:
            w.ue(0)
        w.u(6, 2 * number + n)
        if bottom is None:
            w.se(0 if self.is_one_moment(number) else -1 if self.bottom_first else 1)
        if not intra:
            w.u(1, 1)             # num_ref_idx_active_override_flag
            w.ue(refs - 1)
            w.u(1, 0)
        if idr:
            w.u(2, 0)
        else:
            w.u(1, 0)
        w.se(14)                  # strong filters
        skipped = 0
        for i in range(count):
            kind = "pcm" if intra else self.rng.choice(["skip", "skip", "move", "move", "move", "pcm"])
            if kind == "skip":
                skipped += 1
                continue
            if not intra:
                w.ue(skipped)
                skipped = 0
            if kind == "pcm":
                w.ue(25 if intra else 30)
                w.align_zero()
                base, slope = self.rng.randrange(16, 200), self.rng.randrange(-3, 4)
                w.raw(bytes(max(1, min(254, base + slope * (x - y) + self.rng.randrange(8))) for y in range(16) for x in range(16)))
                w.raw(bytes(self.rng.randrange(90, 170) for _ in range(128)))
                continue
            shape = self.rng.randrange(3)
            w.ue(shape)
            parts = 1 if shape == 0 else 2
            for _ in range(parts if refs > 1 else 0):
                index = self.rng.randrange(refs)
                if refs == 2:
                    w.u(1, 1 - index)
                else:
                    w.ue(index)
            for _ in range(2 * parts):
                w.se(self.rng.randrange(-9, 10))
            w.ue(0)               # coded_block_pattern of a macroblock that is predicted from others
        if skipped:
            w.ue(skipped)
        return w.nal(3, 5 if idr else 1)

    def build(self):
        """What Synth.build returns."""
        sps, pps = self.sps(), self.pps()
        start = b"\x00\x00\x00\x01"
        times = [(512 * i, 512 * i) for i in range(self.frames)]
        return sps, pps, self.aus, times, b"".join(start + nal for nal in [sps, pps, *(nal for unit in self.aus for nal in unit)])
