"""Bit-level helpers for the H.264 backend tests.

A reader and a writer for RBSP bit strings (with emulation prevention), and
parsers for the parts of SPS, PPS and slice headers that the tests look at.
Only what the tests need is implemented: 4:2:0, frame macroblocks, one slice
group.
"""


def unescape(payload):
    """Remove emulation_prevention_three_byte from a NAL payload."""
    out = bytearray()
    zeros = 0
    for b in payload:
        if zeros >= 2 and b == 3:
            zeros = 0
            continue
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def escape(rbsp):
    """Insert emulation_prevention_three_byte into an RBSP."""
    out = bytearray()
    zeros = 0
    for b in rbsp:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


class BitReader:
    def __init__(self, payload):
        self.data = unescape(payload)
        self.pos = 0
        end = len(self.data)
        while end > 0 and self.data[end - 1] == 0:
            end -= 1
        if end == 0:
            self.last_one = -1
        else:
            b = self.data[end - 1]
            low = (b & -b).bit_length() - 1
            self.last_one = (end - 1) * 8 + (7 - low)

    def u(self, n):
        v = 0
        for _ in range(n):
            v = (v << 1) | ((self.data[self.pos >> 3] >> (7 - (self.pos & 7))) & 1)
            self.pos += 1
        return v

    def ue(self):
        zeros = 0
        while self.u(1) == 0:
            zeros += 1
        return (1 << zeros) - 1 + (self.u(zeros) if zeros else 0)

    def se(self):
        k = self.ue()
        return (k + 1) // 2 if k & 1 else -(k // 2)

    def more_rbsp_data(self):
        return self.pos < self.last_one


class BitWriter:
    def __init__(self):
        self.bits = []

    def u(self, n, v):
        if v < 0 or v >= (1 << n):
            raise ValueError("value %d does not fit in %d bits" % (v, n))
        for i in range(n - 1, -1, -1):
            self.bits.append((v >> i) & 1)

    def ue(self, v):
        if v < 0:
            raise ValueError("ue(%d)" % v)
        n = (v + 1).bit_length()
        self.u(n - 1, 0)
        self.u(n, v + 1)

    def se(self, v):
        self.ue(2 * v - 1 if v > 0 else -2 * v)

    def te(self, v, cmax):
        # te(v): one inverted bit when the range is 0..1, ue(v) otherwise.
        if cmax == 1:
            self.u(1, 1 - v)
        else:
            self.ue(v)

    def align_zero(self):
        while len(self.bits) % 8:
            self.bits.append(0)

    def raw(self, data):
        if len(self.bits) % 8:
            raise ValueError("raw bytes need byte alignment")
        for b in data:
            self.u(8, b)

    def rbsp(self):
        """The bits followed by rbsp_trailing_bits, as bytes."""
        bits = self.bits + [1]
        while len(bits) % 8:
            bits.append(0)
        out = bytearray()
        for i in range(0, len(bits), 8):
            v = 0
            for b in bits[i:i + 8]:
                v = (v << 1) | b
            out.append(v)
        return bytes(out)

    def nal(self, ref_idc, nal_type):
        return bytes([(ref_idc << 5) | nal_type]) + escape(self.rbsp())


HIGH_PROFILES = (100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)


def _skip_scaling_list(br, size):
    last, nxt = 8, 8
    for _ in range(size):
        if nxt != 0:
            nxt = (last + br.se() + 256) % 256
        last = last if nxt == 0 else nxt


def parse_sps(nal):
    br = BitReader(nal[1:])
    s = {}
    s["profile_idc"] = br.u(8)
    br.u(8)
    s["level_idc"] = br.u(8)
    s["id"] = br.ue()
    s["chroma_format_idc"] = 1
    s["scaling_matrix"] = False
    if s["profile_idc"] in HIGH_PROFILES:
        s["chroma_format_idc"] = br.ue()
        if s["chroma_format_idc"] == 3:
            br.u(1)
        br.ue()
        br.ue()
        br.u(1)
        if br.u(1):
            s["scaling_matrix"] = True
            for i in range(8 if s["chroma_format_idc"] != 3 else 12):
                if br.u(1):
                    _skip_scaling_list(br, 16 if i < 6 else 64)
    s["log2_max_frame_num"] = br.ue() + 4
    s["poc_type"] = br.ue()
    s["log2_max_poc_lsb"] = 0
    s["delta_pic_order_always_zero"] = False
    if s["poc_type"] == 0:
        s["log2_max_poc_lsb"] = br.ue() + 4
    elif s["poc_type"] == 1:
        s["delta_pic_order_always_zero"] = bool(br.u(1))
        br.se()
        br.se()
        for _ in range(br.ue()):
            br.se()
    s["max_num_ref_frames"] = br.ue()
    s["gaps_in_frame_num_allowed"] = bool(br.u(1))
    s["width_mbs"] = br.ue() + 1
    s["height_mbs"] = br.ue() + 1
    s["frame_mbs_only"] = bool(br.u(1))
    if not s["frame_mbs_only"]:
        br.u(1)
    s["direct_8x8_inference"] = bool(br.u(1))
    s["cropping"] = bool(br.u(1))
    return s


def parse_pps(nal):
    br = BitReader(nal[1:])
    p = {}
    p["id"] = br.ue()
    p["sps_id"] = br.ue()
    p["cabac"] = bool(br.u(1))
    p["bottom_field_pic_order"] = bool(br.u(1))
    p["num_slice_groups"] = br.ue() + 1
    if p["num_slice_groups"] != 1:
        raise ValueError("slice groups are outside what the tests parse")
    p["num_ref_idx_default"] = [br.ue() + 1, br.ue() + 1]
    p["weighted_pred"] = bool(br.u(1))
    p["weighted_bipred_idc"] = br.u(2)
    p["pic_init_qp"] = 26 + br.se()
    br.se()
    p["chroma_qp_index_offset"] = br.se()
    p["deblocking_filter_control"] = bool(br.u(1))
    p["constrained_intra_pred"] = bool(br.u(1))
    p["redundant_pic_cnt"] = bool(br.u(1))
    p["transform_8x8"] = False
    p["scaling_matrix"] = False
    if br.more_rbsp_data():
        p["transform_8x8"] = bool(br.u(1))
        p["scaling_matrix"] = bool(br.u(1))
    return p


def parse_slice_header(nal, spss, ppss):
    """Parse a slice header. spss / ppss map ids to parsed parameter sets."""
    nal_type = nal[0] & 0x1F
    ref_idc = nal[0] >> 5
    br = BitReader(nal[1:])
    h = {"nal_type": nal_type, "ref_idc": ref_idc, "idr": nal_type == 5}
    h["first_mb"] = br.ue()
    h["type"] = "PBI"[br.ue() % 5]
    pps = ppss[br.ue()]
    sps = spss[pps["sps_id"]]
    h["pps"] = pps
    h["sps"] = sps
    h["frame_num"] = br.u(sps["log2_max_frame_num"])
    if not sps["frame_mbs_only"]:
        raise ValueError("field coding is outside what the tests parse")
    if h["idr"]:
        h["idr_pic_id"] = br.ue()
    if sps["poc_type"] == 0:
        h["poc_lsb"] = br.u(sps["log2_max_poc_lsb"])
        if pps["bottom_field_pic_order"]:
            br.se()
    elif sps["poc_type"] == 1 and not sps["delta_pic_order_always_zero"]:
        h["delta_poc0"] = br.se()
        if pps["bottom_field_pic_order"]:
            br.se()
    if pps["redundant_pic_cnt"]:
        br.ue()
    if h["type"] == "B":
        h["direct_spatial"] = bool(br.u(1))
    h["num_ref_idx"] = [0, 0]
    h["list_mod"] = [[], []]
    h["explicit_weights"] = False
    if h["type"] != "I":
        n = list(pps["num_ref_idx_default"])
        if br.u(1):
            n[0] = br.ue() + 1
            if h["type"] == "B":
                n[1] = br.ue() + 1
        if h["type"] == "P":
            n[1] = 0
        h["num_ref_idx"] = n
        for lst in range(2 if h["type"] == "B" else 1):
            if br.u(1):
                while True:
                    op = br.ue()
                    if op == 3:
                        break
                    h["list_mod"][lst].append((op, br.ue()))
        if (pps["weighted_pred"] and h["type"] == "P") or (pps["weighted_bipred_idc"] == 1 and h["type"] == "B"):
            h["explicit_weights"] = True
            br.ue()
            if sps["chroma_format_idc"] != 0:
                br.ue()
            for lst in range(2 if h["type"] == "B" else 1):
                for _ in range(n[lst]):
                    if br.u(1):
                        br.se()
                        br.se()
                    if sps["chroma_format_idc"] != 0 and br.u(1):
                        for _ in range(4):
                            br.se()
    h["mmco"] = []
    h["long_term_reference_flag"] = False
    if ref_idc != 0:
        if h["idr"]:
            br.u(1)
            h["long_term_reference_flag"] = bool(br.u(1))
        elif br.u(1):
            while True:
                op = br.ue()
                if op == 0:
                    break
                h["mmco"].append(op)
                if op in (1, 3):
                    br.ue()
                if op in (2, 3, 4, 6):
                    br.ue()
    if pps["cabac"] and h["type"] != "I":
        h["cabac_init_idc"] = br.ue()
    h["slice_qp"] = pps["pic_init_qp"] + br.se()
    h["deblock_idc"] = 0
    h["deblock_offsets"] = (0, 0)
    if pps["deblocking_filter_control"]:
        h["deblock_idc"] = br.ue()
        if h["deblock_idc"] != 1:
            h["deblock_offsets"] = (br.se(), br.se())
    return h
