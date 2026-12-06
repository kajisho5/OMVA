#!/usr/bin/env python3
"""usage-report (aggregate view of the usage record) tests.

Builds usage-record files with known content, runs `usage-report`, and
checks every aggregate against values computed independently here with
exact rational arithmetic (no tolerance). Also checks that the three
output formats agree, that lines that are not usage records are counted
and listed instead of dropped, that the record file is never modified,
and the structured-error / usage-error surface. The end-to-end section
records real runs of `probe` and aggregates them.

Run: python3 tests/usage_report/run_tests.py   (expects target/release built)
"""
import csv
import hashlib
import io
import json
import os
import random
import subprocess
import sys
import tempfile
import wave
import xml.etree.ElementTree as ET
from collections import Counter, OrderedDict
from decimal import Decimal
from fractions import Fraction

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = os.path.join(ROOT, "target", "release")
SAMPLES = os.path.join(ROOT, "tests", "samples")
USAGE_LINE = "Usage: usage-report [--format json|xml|csv] [<usage.jsonl>]"
CHECK_NAMES = [
    "lines", "lines_accounted", "blank_lines", "records", "invalid_lines",
    "runs_sum_over_tools", "completed_sum_over_tools", "failed_sum_over_tools",
    "completed_plus_failed", "failure_counts_sum_over_tools",
    "failure_counts_sum_overall", "total_seconds_sum_over_tools",
]

FAILURES = []
COUNT = [0]


def check(name, cond, detail=""):
    COUNT[0] += 1
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""))
    if not cond:
        FAILURES.append(name)


def run(tool, args, env_extra=None, cwd=None):
    env = dict(os.environ)
    env.pop("OMVA_USAGE_LOG", None)
    env.pop("XDG_STATE_HOME", None)
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [os.path.join(BIN, tool)] + args,
        capture_output=True, text=True, env=env, cwd=cwd, timeout=120,
    )


def rec(tool, status="completed", kind=None, reason=None, seconds="0.01", flags=()):
    """One record line exactly as usage.rs writes it (keys sorted, compact).
    `seconds` is given as text so the test controls the exact digits."""
    return ('{"flags":%s,"kind":%s,"reason":%s,"seconds":%s,"status":%s,"tool":%s,"version":"0.1.0"}'
            % (json.dumps(list(flags), separators=(",", ":")), json.dumps(kind), json.dumps(reason),
               seconds, json.dumps(status), json.dumps(tool)))


def write(path, lines, trailing_newline=True):
    data = "\n".join(lines) + ("\n" if trailing_newline and lines else "")
    with open(path, "wb") as f:
        f.write(data.encode("utf-8"))


def micros_str(fr):
    """Fraction of seconds -> text with six decimals, rounding half up."""
    m = (fr * 1_000_000 * 2 + 1) // 2
    return f"{m // 1_000_000}.{m % 1_000_000:06d}"


def expected(records):
    """Independent aggregation. records: list of (tool, status, kind, reason,
    seconds_text). Returns the same shape as the JSON report sections."""
    def summarize(rs):
        total = sum((Fraction(Decimal(r[4])) for r in rs), Fraction(0))
        return {
            "runs": len(rs),
            "completed": sum(1 for r in rs if r[1] == "completed"),
            "failed": sum(1 for r in rs if r[1] == "failed"),
            "total_seconds": micros_str(total),
            "mean_seconds": micros_str(total / len(rs)) if rs else None,
        }

    def failures(rs):
        c = Counter((r[2], r[3]) for r in rs if r[1] == "failed")
        key = lambda kv: (-kv[1], (kv[0][0] is not None, kv[0][0] or ""), (kv[0][1] is not None, kv[0][1] or ""))
        return [{"kind": k, "reason": rn, "count": n} for (k, rn), n in sorted(c.items(), key=key)]

    tools = []
    for name in sorted({r[0] for r in records}, key=lambda s: s.encode("utf-8")):
        rs = [r for r in records if r[0] == name]
        t = OrderedDict(tool=name)
        t.update(summarize(rs))
        t["failures"] = failures(rs)
        tools.append(t)
    return {"totals": summarize(records), "tools": tools, "failures": failures(records)}


def load_json(stdout):
    """Parse the JSON report keeping the seconds values as their exact text."""
    return json.loads(stdout, parse_float=lambda s: s)


def compare(name, report, records):
    exp = expected(records)
    check(name + ": totals", report["totals"] == exp["totals"], f'{report["totals"]} != {exp["totals"]}')
    check(name + ": tools", report["tools"] == exp["tools"],
          json.dumps(report["tools"])[:400] + " != " + json.dumps(exp["tools"])[:400])
    check(name + ": failures", report["failures"] == exp["failures"],
          f'{report["failures"]} != {exp["failures"]}')
    check(name + ": verified", report["verified"] is True)
    check(name + ": check names", [c["name"] for c in report["checks"]] == CHECK_NAMES,
          str([c["name"] for c in report["checks"]]))
    check(name + ": all checks ok",
          all(c["ok"] is True and c["expected"] == c["actual"] for c in report["checks"]))


def from_xml(text):
    """XML report -> the same dict shape as the JSON report."""
    root = ET.fromstring(text)

    def fail(e):
        return {"kind": e.get("kind"), "reason": e.get("reason"), "count": int(e.get("count"))}

    def nums(e):
        return {"runs": int(e.get("runs")), "completed": int(e.get("completed")),
                "failed": int(e.get("failed")), "total_seconds": e.get("total_seconds"),
                "mean_seconds": e.get("mean_seconds")}

    inp = root.find("input")
    tools = []
    for e in root.find("tools").findall("tool"):
        t = OrderedDict(tool=e.get("name"))
        t.update(nums(e))
        t["failures"] = [fail(f) for f in e.findall("failure")]
        tools.append(t)
    return {
        "root": root.tag,
        "verified": root.get("verified") == "true",
        "input": {
            "path": inp.get("path"), "lines": int(inp.get("lines")), "records": int(inp.get("records")),
            "invalid_lines": int(inp.get("invalid_lines")), "blank_lines": int(inp.get("blank_lines")),
            "invalid_line_numbers": [int(x.get("number")) for x in inp.findall("invalid_line")],
            "invalid_line_numbers_truncated": inp.get("invalid_line_numbers_truncated") == "true",
        },
        "totals": nums(root.find("totals")),
        "tools": tools,
        "failures": [fail(f) for f in root.find("failures").findall("failure")],
        "checks": [{"name": c.get("name"), "expected": c.get("expected"), "actual": c.get("actual"),
                    "ok": c.get("ok") == "true"} for c in root.find("checks").findall("check")],
    }


def from_csv(text):
    """CSV report -> the same dict shape as the JSON report."""
    rows = list(csv.reader(io.StringIO(text)))
    none = lambda s: s if s != "" else None
    out = {"tools": [], "failures": [], "checks": [], "verified": False, "order": [r[0] for r in rows]}
    inv = []
    by_tool = {}
    for r in rows:
        if r[0] == "input":
            out["input"] = {"path": r[1], "lines": int(r[2]), "records": int(r[3]),
                            "invalid_lines": int(r[4]), "blank_lines": int(r[5]),
                            "invalid_line_numbers_truncated": r[6] == "true"}
        elif r[0] == "invalid_line":
            inv.append(int(r[1]))
        elif r[0] == "totals":
            out["totals"] = {"runs": int(r[1]), "completed": int(r[2]), "failed": int(r[3]),
                             "total_seconds": r[4], "mean_seconds": none(r[5])}
        elif r[0] == "tool":
            t = OrderedDict(tool=r[1], runs=int(r[2]), completed=int(r[3]), failed=int(r[4]),
                            total_seconds=r[5], mean_seconds=none(r[6]), failures=[])
            by_tool[r[1]] = t
            out["tools"].append(t)
        elif r[0] == "tool_failure":
            by_tool[r[1]]["failures"].append({"kind": none(r[2]), "reason": none(r[3]), "count": int(r[4])})
        elif r[0] == "failure":
            out["failures"].append({"kind": none(r[1]), "reason": none(r[2]), "count": int(r[3])})
        elif r[0] == "check":
            out["checks"].append({"name": r[1], "expected": r[2], "actual": r[3], "ok": r[4] == "true"})
        elif r[0] == "verified":
            out["verified"] = r[1] == "true"
        else:
            out.setdefault("unknown_rows", []).append(r)
    out["input"]["invalid_line_numbers"] = inv
    return out


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def err_of(r):
    return json.loads(r.stderr)["error"]


def main():
    tmp = tempfile.mkdtemp(prefix="omva-usage-report-")

    # ---- 1. Known content: every aggregate equals the independent computation
    recs1 = [
        ("probe", "completed", None, None, "0.01"),
        ("probe", "completed", None, None, "0.02"),
        ("probe", "failed", "io_error", "file_not_found", "0.0"),
        ("probe", "failed", "io_error", "file_not_found", "0.0"),
        ("probe", "failed", "unsupported_format", "unsupported_format", "0.0"),
        ("probe", "failed", "usage", None, "0.0"),
        ("cut", "completed", None, None, "1.25"),
        ("cut", "failed", "invalid_argument", "start_out_of_range", "0.03"),
        ("remux", "completed", None, None, "12.5"),
        ("loudness", "failed", "verification_failed", "target_mismatch", "3.07"),
        ("silence", "completed", None, None, "0.4"),
        ("decode", "failed", "internal", None, "0.11"),
    ]
    f1 = os.path.join(tmp, "known.jsonl")
    write(f1, [rec(t, s, k, rn, sec) for t, s, k, rn, sec in recs1])
    r = run("usage-report", [f1])
    check("known: exit 0", r.returncode == 0, r.stderr[:300])
    check("known: stderr empty", r.stderr == "")
    rep = load_json(r.stdout)
    check("known: top-level keys", list(rep.keys()) == ["input", "totals", "tools", "failures", "verified", "checks"],
          str(list(rep.keys())))
    check("known: input", rep["input"] == {
        "path": f1, "lines": 12, "records": 12, "invalid_lines": 0, "blank_lines": 0,
        "invalid_line_numbers": [], "invalid_line_numbers_truncated": False}, str(rep["input"]))
    compare("known", rep, recs1)
    # Spot values written out by hand, so the helper above is itself pinned.
    check("known: totals by hand", rep["totals"] == {
        "runs": 12, "completed": 5, "failed": 7, "total_seconds": "17.390000", "mean_seconds": "1.449167"},
        str(rep["totals"]))
    probe = [t for t in rep["tools"] if t["tool"] == "probe"][0]
    check("known: probe by hand", probe == {
        "tool": "probe", "runs": 6, "completed": 2, "failed": 4,
        "total_seconds": "0.030000", "mean_seconds": "0.005000",
        "failures": [
            {"kind": "io_error", "reason": "file_not_found", "count": 2},
            {"kind": "unsupported_format", "reason": "unsupported_format", "count": 1},
            {"kind": "usage", "reason": None, "count": 1},
        ]}, json.dumps(probe))
    check("known: tool order", [t["tool"] for t in rep["tools"]] ==
          ["cut", "decode", "loudness", "probe", "remux", "silence"], str([t["tool"] for t in rep["tools"]]))
    check("known: overall failures by hand", rep["failures"] == [
        {"kind": "io_error", "reason": "file_not_found", "count": 2},
        {"kind": "internal", "reason": None, "count": 1},
        {"kind": "invalid_argument", "reason": "start_out_of_range", "count": 1},
        {"kind": "unsupported_format", "reason": "unsupported_format", "count": 1},
        {"kind": "usage", "reason": None, "count": 1},
        {"kind": "verification_failed", "reason": "target_mismatch", "count": 1},
    ], json.dumps(rep["failures"]))

    # ---- 2. The three formats carry the same data
    rj = run("usage-report", ["--format", "json", f1])
    check("formats: --format json equals default", rj.stdout == r.stdout and rj.returncode == 0)
    rx = run("usage-report", ["--format", "xml", f1])
    rc = run("usage-report", [f1, "--format", "csv"])
    check("formats: xml exit 0", rx.returncode == 0, rx.stderr[:200])
    check("formats: csv exit 0", rc.returncode == 0, rc.stderr[:200])
    check("formats: xml declaration", rx.stdout.startswith('<?xml version="1.0" encoding="UTF-8"?>\n<usage-report verified="true">'))
    x = from_xml(rx.stdout)
    c = from_csv(rc.stdout)
    for key in ("input", "totals", "tools", "failures", "checks", "verified"):
        check(f"formats: xml {key} == json", x[key] == rep[key], f"{x[key]} != {rep[key]}")
        check(f"formats: csv {key} == json", c[key] == rep[key], f"{c[key]} != {rep[key]}")
    check("formats: csv no unknown rows", "unknown_rows" not in c)
    check("formats: csv has no header row", c["order"][0] == "input")
    check("formats: csv row order", [k for i, k in enumerate(c["order"]) if i == 0 or c["order"][i - 1] != k] ==
          ["input", "totals", "tool", "tool_failure", "failure", "check", "verified"], str(c["order"]))
    check("formats: csv ends with verified,true", rc.stdout.rstrip("\n").endswith("verified,true"))

    # ---- 3. Lines that are not usage records are counted and listed, never dropped
    good = rec("probe", seconds="0.5")
    bad = OrderedDict([
        ("not json", "this is not json"),
        ("truncated line", good[:40]),
        ("json but not an object", "[1,2,3]"),
        ("missing field (no version)", '{"flags":[],"kind":null,"reason":null,"seconds":0.5,"status":"completed","tool":"probe"}'),
        ("extra field", good[:-1] + ',"path":"/x"}'),
        ("duplicate key", good[:-1].replace('"tool":"probe"', '"tool":"probe","tool":"cut"') + "}"),
        ("unknown status", rec("probe", status="running")),
        ("status not a string", good.replace('"status":"completed"', '"status":true')),
        ("negative seconds", rec("probe", seconds="-0.5")),
        ("seconds as string", rec("probe", seconds='"0.5"')),
        ("seconds with exponent", rec("probe", seconds="5e-1")),
        ("seconds null", rec("probe", seconds="null")),
        ("flags not an array", good.replace('"flags":[]', '"flags":"--format"')),
        ("flags with a non-string", good.replace('"flags":[]', '"flags":[1]')),
        ("kind is a number", good.replace('"kind":null', '"kind":3')),
        ("reason is an object", good.replace('"reason":null', '"reason":{}')),
        ("empty tool name", rec("")),
        ("tool not a string", good.replace('"tool":"probe"', '"tool":7')),
        ("version not a string", good.replace('"version":"0.1.0"', '"version":1')),
        ("trailing garbage", good + " x"),
        ("two objects on one line", good + good),
        ("leading zero number", rec("probe", seconds="00.5")),
    ])
    for label, line in bad.items():
        p = os.path.join(tmp, "bad-one.jsonl")
        write(p, [good, line, good])
        r = run("usage-report", [p])
        ok = r.returncode == 0
        rp = load_json(r.stdout) if ok else {}
        check(f"invalid [{label}]: counted, listed, others kept",
              ok and rp["input"]["lines"] == 3 and rp["input"]["records"] == 2
              and rp["input"]["invalid_lines"] == 1 and rp["input"]["invalid_line_numbers"] == [2]
              and rp["totals"]["runs"] == 2 and rp["totals"]["total_seconds"] == "1.000000",
              (r.stdout[:300] + r.stderr[:200]))

    # A line that is not valid UTF-8
    p = os.path.join(tmp, "bad-utf8.jsonl")
    with open(p, "wb") as f:
        f.write(good.encode() + b"\n" + good.encode().replace(b"probe", b"pr\xffbe") + b"\n")
    r = run("usage-report", [p])
    rp = load_json(r.stdout)
    check("invalid [not UTF-8]: counted", r.returncode == 0 and rp["input"]["records"] == 1
          and rp["input"]["invalid_line_numbers"] == [2], r.stdout[:200])

    # Accepted variations: whitespace inside the object, CRLF line ends,
    # a key order other than the recorder's, an escaped string, blank lines.
    p = os.path.join(tmp, "variations.jsonl")
    reordered = '{ "tool" : "cut", "version":"0.1.0", "status":"failed", "seconds":2, "reason":"x_y", "kind":"io_error", "flags":["--start","--output"] }'
    escaped = rec("probe", seconds="0.25").replace('"tool":"probe"', '"tool":"pro\\u0062e"')
    with open(p, "wb") as f:
        f.write((good + "\r\n" + "\r\n" + reordered + "\n" + "   \n" + escaped + "\n\n").encode())
    r = run("usage-report", [p])
    rp = load_json(r.stdout)
    check("variations: exit 0", r.returncode == 0, r.stderr[:200])
    check("variations: input counts", rp["input"]["lines"] == 6 and rp["input"]["records"] == 3
          and rp["input"]["blank_lines"] == 3 and rp["input"]["invalid_lines"] == 0, str(rp["input"]))
    compare("variations", rp, [("probe", "completed", None, None, "0.5"),
                               ("cut", "failed", "io_error", "x_y", "2"),
                               ("probe", "completed", None, None, "0.25")])

    # More invalid lines than are listed: the count is exact, the list is cut at 20 and says so
    p = os.path.join(tmp, "many-bad.jsonl")
    write(p, ["garbage"] * 25 + [good])
    r = run("usage-report", [p])
    rp = load_json(r.stdout)
    check("many-invalid: exact count", rp["input"]["invalid_lines"] == 25 and rp["input"]["records"] == 1, str(rp["input"]))
    check("many-invalid: first 20 listed", rp["input"]["invalid_line_numbers"] == list(range(1, 21)))
    check("many-invalid: truncation flagged", rp["input"]["invalid_line_numbers_truncated"] is True)
    xx = from_xml(run("usage-report", ["--format", "xml", p]).stdout)
    cc = from_csv(run("usage-report", ["--format", "csv", p]).stdout)
    check("many-invalid: xml input == json", xx["input"] == rp["input"], str(xx["input"]))
    check("many-invalid: csv input == json", cc["input"] == rp["input"], str(cc["input"]))

    # ---- 4. Boundaries
    p = os.path.join(tmp, "empty.jsonl")
    open(p, "wb").close()
    r = run("usage-report", [p])
    rp = load_json(r.stdout)
    check("empty: exit 0", r.returncode == 0, r.stderr[:200])
    check("empty: input", rp["input"]["lines"] == 0 and rp["input"]["records"] == 0 and rp["input"]["blank_lines"] == 0,
          str(rp["input"]))
    check("empty: totals, mean is null", rp["totals"] == {
        "runs": 0, "completed": 0, "failed": 0, "total_seconds": "0.000000", "mean_seconds": None}, str(rp["totals"]))
    check("empty: no tools, no failures", rp["tools"] == [] and rp["failures"] == [])
    xx = from_xml(run("usage-report", ["--format", "xml", p]).stdout)
    cc = from_csv(run("usage-report", ["--format", "csv", p]).stdout)
    for key in ("input", "totals", "tools", "failures", "checks", "verified"):
        check(f"empty: xml {key} == json", xx[key] == rp[key], f"{xx[key]} != {rp[key]}")
        check(f"empty: csv {key} == json", cc[key] == rp[key], f"{cc[key]} != {rp[key]}")

    p = os.path.join(tmp, "no-final-newline.jsonl")
    write(p, [rec("probe", seconds="0.1"), rec("cut", seconds="0.2")], trailing_newline=False)
    rp = load_json(run("usage-report", [p]).stdout)
    check("no-final-newline: both lines read", rp["input"]["lines"] == 2 and rp["input"]["records"] == 2
          and rp["totals"]["total_seconds"] == "0.300000", str(rp["input"]))

    p = os.path.join(tmp, "all-completed.jsonl")
    write(p, [rec("probe", seconds="0.3")] * 3)
    rp = load_json(run("usage-report", [p]).stdout)
    check("all-completed: no failures", rp["failures"] == [] and rp["tools"][0]["failures"] == []
          and rp["totals"] == {"runs": 3, "completed": 3, "failed": 0,
                               "total_seconds": "0.900000", "mean_seconds": "0.300000"}, str(rp["totals"]))

    # The mean is rounded half up at the sixth decimal: 0.01 / 32 = 0.0003125 exactly
    p = os.path.join(tmp, "tie.jsonl")
    write(p, [rec("probe", seconds="0.01")] + [rec("probe", seconds="0.0")] * 31)
    rp = load_json(run("usage-report", [p]).stdout)
    check("mean rounding: exact tie rounds up", rp["totals"]["mean_seconds"] == "0.000313", rp["totals"]["mean_seconds"])
    # ... and just below a tie rounds down: 0.07 / 16 = 0.004375 (exact, no rounding)
    p = os.path.join(tmp, "exact.jsonl")
    write(p, [rec("probe", seconds="0.07")] + [rec("probe", seconds="0.0")] * 15)
    rp = load_json(run("usage-report", [p]).stdout)
    check("mean rounding: exact value kept", rp["totals"]["mean_seconds"] == "0.004375", rp["totals"]["mean_seconds"])
    # Sums are exact (0.1 added ten times is exactly 1, not 0.9999999...)
    p = os.path.join(tmp, "sum.jsonl")
    write(p, [rec("probe", seconds="0.1")] * 10)
    rp = load_json(run("usage-report", [p]).stdout)
    check("sum: exact", rp["totals"]["total_seconds"] == "1.000000" and rp["totals"]["mean_seconds"] == "0.100000",
          str(rp["totals"]))

    # A failed record with kind null and reason null is its own failure row
    p = os.path.join(tmp, "null-kind.jsonl")
    write(p, [rec("probe", "failed", None, None), rec("probe", "failed", "io_error", None),
              rec("probe", "failed", None, None)])
    rp = load_json(run("usage-report", [p]).stdout)
    check("null kind: grouped", rp["failures"] == [{"kind": None, "reason": None, "count": 2},
                                                   {"kind": "io_error", "reason": None, "count": 1}], str(rp["failures"]))
    xx = from_xml(run("usage-report", ["--format", "xml", p]).stdout)
    cc = from_csv(run("usage-report", ["--format", "csv", p]).stdout)
    check("null kind: xml == json", xx["failures"] == rp["failures"] and xx["tools"] == rp["tools"])
    check("null kind: csv == json", cc["failures"] == rp["failures"] and cc["tools"] == rp["tools"])

    # Names that need escaping survive all three formats unchanged
    odd = 'a "b", <c> & \'d\''
    p = os.path.join(tmp, "odd names, \"quoted\" & <tagged>.jsonl")
    write(p, [rec(odd, "failed", 'k,"1"', "r<2>&"), rec(odd)])
    rj = run("usage-report", [p])
    rp = load_json(rj.stdout)
    check("escaping: json", rj.returncode == 0 and rp["input"]["path"] == p and rp["tools"][0]["tool"] == odd
          and rp["failures"] == [{"kind": 'k,"1"', "reason": "r<2>&", "count": 1}], rj.stdout[:300])
    xx = from_xml(run("usage-report", ["--format", "xml", p]).stdout)
    cc = from_csv(run("usage-report", ["--format", "csv", p]).stdout)
    for key in ("input", "tools", "failures"):
        check(f"escaping: xml {key} == json", xx[key] == rp[key], f"{xx[key]} != {rp[key]}")
        check(f"escaping: csv {key} == json", cc[key] == rp[key], f"{cc[key]} != {rp[key]}")

    # ---- 5. A larger seeded data set against the independent computation
    rng = random.Random(20261206)
    tools = ["probe", "remux", "cut", "extract", "join", "decode", "loudness", "silence"]
    fails = [("io_error", "file_not_found"), ("io_error", "io_error"), ("usage", None),
             ("unsupported_format", "unsupported_format"), ("corrupt_file", "truncated"),
             ("invalid_argument", "bad_value"), ("verification_failed", "mismatch"), ("internal", None)]
    recs5, lines5 = [], []
    for _ in range(5000):
        t = rng.choice(tools)
        sec = f"{rng.randint(0, 99999) / 100:.2f}".rstrip("0")
        sec = sec + "0" if sec.endswith(".") else sec
        if rng.random() < 0.3:
            k, rn = rng.choice(fails)
            recs5.append((t, "failed", k, rn, sec))
        else:
            recs5.append((t, "completed", None, None, sec))
        lines5.append(rec(*recs5[-1][:4], seconds=sec, flags=rng.sample(["--format", "--output", "--start"], rng.randint(0, 3))))
        if rng.random() < 0.02:
            lines5.append("")
        if rng.random() < 0.02:
            lines5.append("{broken")
    f5 = os.path.join(tmp, "seeded.jsonl")
    write(f5, lines5)
    r = run("usage-report", [f5])
    rp = load_json(r.stdout)
    check("seeded: exit 0", r.returncode == 0, r.stderr[:200])
    check("seeded: input counts", rp["input"]["lines"] == len(lines5) and rp["input"]["records"] == 5000
          and rp["input"]["blank_lines"] == lines5.count("") and rp["input"]["invalid_lines"] == lines5.count("{broken"),
          str(rp["input"]))
    compare("seeded", rp, recs5)
    xx = from_xml(run("usage-report", ["--format", "xml", f5]).stdout)
    cc = from_csv(run("usage-report", ["--format", "csv", f5]).stdout)
    for key in ("input", "totals", "tools", "failures"):
        check(f"seeded: xml {key} == json", xx[key] == rp[key])
        check(f"seeded: csv {key} == json", cc[key] == rp[key])

    # ---- 6. Read-only: the record file is never modified, and no run is recorded
    before = (sha(f5), os.stat(f5).st_size, os.stat(f5).st_mtime_ns)
    for fmt in ("json", "xml", "csv"):
        run("usage-report", ["--format", fmt, f5], {"OMVA_USAGE_LOG": f5})
    check("read-only: bytes, size and mtime unchanged",
          (sha(f5), os.stat(f5).st_size, os.stat(f5).st_mtime_ns) == before)
    if os.name != "nt":
        os.chmod(f5, 0o444)
        r = run("usage-report", [f5])
        check("read-only: works on a file without write permission", r.returncode == 0, r.stderr[:200])
        os.chmod(f5, 0o644)
    other = os.path.join(tmp, "self.jsonl")
    r = run("usage-report", [f1], {"OMVA_USAGE_LOG": other})
    check("no self-record: exit 0", r.returncode == 0)
    check("no self-record: nothing written to OMVA_USAGE_LOG", not os.path.exists(other))
    state = os.path.join(tmp, "state-self")
    r = run("usage-report", [f1], {"OMVA_USAGE_LOG": "1", "XDG_STATE_HOME": state})
    check("no self-record: default location not created", r.returncode == 0 and not os.path.exists(state))
    listing = sorted(os.listdir(tmp))
    run("usage-report", [f1], cwd=tmp)
    check("read-only: no files created next to the record", sorted(os.listdir(tmp)) == listing)

    # ---- 7. Which file is read when none is named
    r = run("usage-report", [], {"OMVA_USAGE_LOG": f1})
    check("default input: OMVA_USAGE_LOG path", r.returncode == 0 and load_json(r.stdout)["input"]["path"] == f1,
          r.stderr[:200])
    state = os.path.join(tmp, "state7")
    os.makedirs(os.path.join(state, "omva"))
    dflt = os.path.join(state, "omva", "usage.jsonl")
    write(dflt, [rec("join", seconds="0.5")])
    for val in ("1", "0", "", None):
        env = {"XDG_STATE_HOME": state}
        if val is not None:
            env["OMVA_USAGE_LOG"] = val
        r = run("usage-report", [], env)
        ok = r.returncode == 0
        rp = load_json(r.stdout) if ok else {}
        check(f"default input: OMVA_USAGE_LOG={val!r} reads the default path",
              ok and rp["input"]["path"] == dflt and rp["tools"][0]["tool"] == "join", r.stderr[:200])
    r = run("usage-report", [f1], {"OMVA_USAGE_LOG": dflt})
    check("default input: a named file wins over OMVA_USAGE_LOG",
          r.returncode == 0 and load_json(r.stdout)["input"]["path"] == f1)
    empty_state = os.path.join(tmp, "state-none")
    r = run("usage-report", [], {"XDG_STATE_HOME": empty_state})
    check("default input: missing default file is file_not_found", r.returncode == 1
          and err_of(r)["category"] == "io_error" and err_of(r)["code"] == "file_not_found", r.stderr[:200])
    check("default input: missing default file is not created", not os.path.exists(empty_state))

    # ---- 8. Structured errors (exit 1) and usage errors (exit 2)
    r = run("usage-report", [os.path.join(tmp, "nope.jsonl")])
    e = err_of(r)
    check("error: file not found", r.returncode == 1 and r.stdout == "" and list(json.loads(r.stderr).keys()) == ["error"]
          and set(e.keys()) == {"code", "category", "message"}
          and e["category"] == "io_error" and e["code"] == "file_not_found", r.stderr[:200])
    r = run("usage-report", [tmp])
    check("error: directory", r.returncode == 1 and r.stdout == "" and err_of(r)["category"] == "io_error"
          and err_of(r)["code"] == "not_a_regular_file", r.stderr[:200])
    if os.name != "nt" and os.geteuid() != 0:
        p = os.path.join(tmp, "unreadable.jsonl")
        write(p, [good])
        os.chmod(p, 0)
        r = run("usage-report", [p])
        check("error: unreadable file", r.returncode == 1 and err_of(r)["category"] == "io_error"
              and err_of(r)["code"] == "io_error", r.stderr[:200])
        os.chmod(p, 0o644)
    for label, args in [
        ("unknown format", ["--format", "yaml", f1]),
        ("format without value", [f1, "--format"]),
        ("unknown option", ["--by-version", f1]),
        ("two input files", [f1, f5]),
    ]:
        r = run("usage-report", args)
        check(f"usage error [{label}]: exit 2, one usage line, no stdout",
              r.returncode == 2 and r.stdout == "" and r.stderr == USAGE_LINE + "\n", r.stderr[:200])

    # ---- 9. End to end: real runs recorded by usage.rs, then aggregated
    log = os.path.join(tmp, "e2e.jsonl")
    wav = os.path.join(tmp, "tone.wav")
    with wave.open(wav, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(8000)
        w.writeframes(b"\x00\x01" * 8000)
    env = {"OMVA_USAGE_LOG": log}
    codes = [
        run("probe", [wav], env).returncode,
        run("probe", ["--format", "xml", wav], env).returncode,
        run("probe", ["--format", "csv", wav], env).returncode,
        run("probe", [os.path.join(tmp, "missing-a.wav")], env).returncode,
        run("probe", [os.path.join(tmp, "missing-b.wav")], env).returncode,
        run("probe", [os.path.join(SAMPLES, "notmedia.txt")], env).returncode,
        run("probe", [], env).returncode,
        run("silence", [wav], env).returncode,
        run("silence", [os.path.join(tmp, "missing-c.wav")], env).returncode,
    ]
    check("e2e: recorded runs exit as expected", codes == [0, 0, 0, 1, 1, 1, 2, 0, 1], str(codes))
    with open(log, encoding="utf-8") as f:
        raw = [json.loads(ln) for ln in f if ln.strip()]
    recs9 = [(x["tool"], x["status"], x["kind"], x["reason"], json.dumps(x["seconds"])) for x in raw]
    r = run("usage-report", [log])
    rp = load_json(r.stdout)
    check("e2e: exit 0, every line is a record", r.returncode == 0 and rp["input"]["records"] == 9
          and rp["input"]["invalid_lines"] == 0 and rp["input"]["lines"] == 9, r.stdout[:300] + r.stderr[:200])
    compare("e2e", rp, recs9)
    by = {t["tool"]: t for t in rp["tools"]}
    check("e2e: probe counts", by["probe"]["runs"] == 7 and by["probe"]["completed"] == 3 and by["probe"]["failed"] == 4,
          json.dumps(by.get("probe")))
    check("e2e: probe failures", by["probe"]["failures"] == [
        {"kind": "io_error", "reason": "file_not_found", "count": 2},
        {"kind": "unsupported_format", "reason": "unsupported_format", "count": 1},
        {"kind": "usage", "reason": None, "count": 1}], json.dumps(by["probe"]["failures"]))
    check("e2e: silence counts", by["silence"]["runs"] == 2 and by["silence"]["completed"] == 1
          and by["silence"]["failures"] == [{"kind": "io_error", "reason": "file_not_found", "count": 1}],
          json.dumps(by.get("silence")))
    check("e2e: overall top failure", rp["failures"][0] == {"kind": "io_error", "reason": "file_not_found", "count": 3},
          json.dumps(rp["failures"]))
    check("e2e: report run added no line", len(open(log, encoding="utf-8").read().splitlines()) == 9)

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES of {COUNT[0]} checks: {FAILURES}")
        return 1
    print(f"ALL USAGE-REPORT TESTS PASSED ({COUNT[0]} checks)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
