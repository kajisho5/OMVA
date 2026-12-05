#!/usr/bin/env python3
"""Compare probe JSON output against ffprobe JSON for the spec fields.

Usage: compare.py <sample> <ffprobe.json> <probe.json>
Prints a table: field | ffprobe | probe | verdict.
Tolerance: duration ±0.15s, bit_rate ±3%, avg_frame_rate ±0.6 (ffprobe
reports a rational from the stream timebase; probe computes frames/duration).
Everything else must match exactly.
"""
import json
import sys
from fractions import Fraction


def num(x):
    try:
        return float(x)
    except (TypeError, ValueError):
        return None


def fps_of(stream):
    v = stream.get("avg_frame_rate")
    if v is None:
        return None
    if isinstance(v, (int, float)):
        return float(v)
    try:
        return float(Fraction(v))
    except Exception:
        return num(v)


def close(a, b, tol_abs=None, tol_rel=None):
    if a is None or b is None:
        return a is b
    d = abs(a - b)
    if tol_abs is not None and d <= tol_abs:
        return True
    if tol_rel is not None and b != 0 and d / abs(b) <= tol_rel:
        return True
    return d == 0


rows = []


def check(label, ref, got, kind="exact"):
    if kind == "exact":
        ok = (ref == got) or (ref is None and got is None)
    elif kind == "duration":
        ok = close(num(ref), num(got), tol_abs=0.15)
    elif kind == "bitrate":
        ok = close(num(ref), num(got), tol_rel=0.03)
    elif kind == "fps":
        ok = close(ref, got, tol_abs=0.6)
    else:
        ok = ref == got
    rows.append((label, ref, got, "OK" if ok else "DIFF"))


def main():
    sample, ref_path, got_path = sys.argv[1], sys.argv[2], sys.argv[3]
    ref = json.load(open(ref_path))
    got = json.load(open(got_path))

    rf, gf = ref.get("format", {}), got.get("format", {})
    check("format.format_name", rf.get("format_name"), gf.get("format_name"))
    check("format.duration", rf.get("duration"), gf.get("duration"), "duration")
    check("format.size", num(rf.get("size")), num(gf.get("size")))
    check("format.bit_rate", rf.get("bit_rate"), gf.get("bit_rate"), "bitrate")

    rs = {s["index"]: s for s in ref.get("streams", [])}
    gs = {s["index"]: s for s in got.get("streams", [])}
    check("streams.count", len(rs), len(gs))
    for idx in sorted(set(rs) | set(gs)):
        r, g = rs.get(idx, {}), gs.get(idx, {})
        p = f"stream[{idx}]"
        check(f"{p}.codec_type", r.get("codec_type"), g.get("codec_type"))
        check(f"{p}.codec_name", r.get("codec_name"), g.get("codec_name"))
        check(f"{p}.width", r.get("width"), g.get("width"))
        check(f"{p}.height", r.get("height"), g.get("height"))
        check(f"{p}.avg_frame_rate", fps_of(r), fps_of(g), "fps")
        check(f"{p}.sample_rate", num(r.get("sample_rate")), num(g.get("sample_rate")))
        check(f"{p}.channels", r.get("channels"), g.get("channels"))
        check(f"{p}.bit_rate", r.get("bit_rate"), g.get("bit_rate"), "bitrate")
        check(f"{p}.duration", r.get("duration"), g.get("duration"), "duration")

    print(f"== {sample} ==")
    w = max(len(r[0]) for r in rows)
    diffs = 0
    for label, ref_v, got_v, verdict in rows:
        if verdict != "OK":
            diffs += 1
        print(f"{label:<{w}}  ffprobe={ref_v!r:<28} probe={got_v!r:<28} {verdict}")
    print(f"-- {len(rows) - diffs}/{len(rows)} OK, {diffs} DIFF")
    return 1 if diffs else 0


if __name__ == "__main__":
    sys.exit(main())
