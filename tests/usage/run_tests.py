#!/usr/bin/env python3
"""Usage-record (telemetry) tests for the OMVA tools.

Mirrors the ffmpeg-skill #689 decision: off unless OMVA_USAGE_LOG turns it
on, local JSONL only, names and codes never values/paths/text, and the
record never changes a run's output or exit code.

Run: python3 tests/usage/run_tests.py   (expects target/release built)
"""
import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = os.path.join(ROOT, "target", "release")
SAMPLES = os.path.join(ROOT, "tests", "samples")
KEYS = {"flags", "kind", "reason", "seconds", "status", "tool", "version"}

FAILURES = []


def check(name, cond, detail=""):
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
        capture_output=True, text=True, env=env, cwd=cwd, timeout=60,
    )


def read_lines(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(ln) for ln in f if ln.strip()]


def check_line(name, rec, tmpdir):
    check(name + ": keys", set(rec.keys()) == KEYS, str(sorted(rec.keys())))
    check(name + ": version", rec["version"] == "0.1.0", str(rec["version"]))
    check(name + ": seconds numeric", isinstance(rec["seconds"], (int, float)) and rec["seconds"] >= 0)
    raw = json.dumps(rec)
    check(name + ": no tmp path leaks", tmpdir not in raw, raw)


def main():
    tmp = tempfile.mkdtemp(prefix="omva-usage-")
    sample = os.path.join(SAMPLES, "sample.mp4")
    log = os.path.join(tmp, "usage.jsonl")

    # 1. OFF (unset): normal run, nothing recorded, output matches the golden file
    state = os.path.join(tmp, "state1")
    r = run("probe", [sample], {"XDG_STATE_HOME": state})
    check("off-unset: exit 0", r.returncode == 0)
    golden = json.load(open(os.path.join(SAMPLES, "probe-sample.mp4.json"), encoding="utf-8"))
    check("off-unset: stdout unchanged", json.loads(r.stdout) == golden)
    check("off-unset: no state dir created", not os.path.exists(state))

    # 2. OFF ("0" and ""): nothing recorded
    for val in ("0", ""):
        state = os.path.join(tmp, "state-off-" + (val or "empty"))
        r = run("probe", [sample], {"OMVA_USAGE_LOG": val, "XDG_STATE_HOME": state})
        check(f"off-{val!r}: exit 0", r.returncode == 0)
        check(f"off-{val!r}: nothing written", not os.path.exists(state))

    # 3. ON success (probe): one line per run, flags are names only
    env = {"OMVA_USAGE_LOG": log}
    r1 = run("probe", [sample], env)
    r2 = run("probe", ["--format", "xml", sample], env)
    check("on-probe: exits 0", r1.returncode == 0 and r2.returncode == 0)
    recs = read_lines(log)
    check("on-probe: 2 lines", len(recs) == 2, str(len(recs)))
    check_line("on-probe#1", recs[0], tmp)
    check("on-probe#1: tool/status", recs[0]["tool"] == "probe" and recs[0]["status"] == "completed")
    check("on-probe#1: kind/reason null", recs[0]["kind"] is None and recs[0]["reason"] is None)
    check("on-probe#1: flags empty", recs[0]["flags"] == [])
    check("on-probe#2: flags", recs[1]["flags"] == ["--format"], str(recs[1]["flags"]))
    check("on-probe: no filename in lines", "sample.mp4" not in open(log).read())

    # 4. ON success (remux): value-taking flags recorded by name, values never.
    # remux shells out to probe for its entry/exit checks; as in ffmpeg-skill
    # ("a tool another tool runs writes its own line") each child probe writes
    # its own line too, and remux's own line comes last.
    log2 = os.path.join(tmp, "u2.jsonl")
    out_mp4 = os.path.join(tmp, "o.mp4")
    r = run("remux", [sample, "--output", out_mp4, "--format", "json"], {"OMVA_USAGE_LOG": log2})
    check("on-remux: exit 0", r.returncode == 0, r.stderr[:200])
    recs = read_lines(log2)
    check("on-remux: child probe lines present", len(recs) >= 2 and all(x["tool"] in ("probe", "remux") for x in recs),
          str([x["tool"] for x in recs]))
    check_line("on-remux", recs[-1], tmp)
    check("on-remux: own line last, tool remux", recs[-1]["tool"] == "remux")
    check("on-remux: flags", recs[-1]["flags"] == ["--format", "--output"], str(recs[-1]["flags"]))
    check("on-remux: output value absent", out_mp4 not in open(log2).read())

    # 5. ON structured failure: kind/reason are the error's category/code
    log3 = os.path.join(tmp, "u3.jsonl")
    r = run("probe", [os.path.join(tmp, "does-not-exist.mp4")], {"OMVA_USAGE_LOG": log3})
    check("on-fail: exit 1", r.returncode == 1)
    recs = read_lines(log3)
    check("on-fail: status/kind/reason",
          recs[0]["status"] == "failed" and recs[0]["kind"] == "io_error" and recs[0]["reason"] == "file_not_found",
          json.dumps(recs[0]))

    # 6. ON usage failure (exit 2): kind "usage"
    log4 = os.path.join(tmp, "u4.jsonl")
    r = run("probe", [], {"OMVA_USAGE_LOG": log4})
    check("on-usage: exit 2", r.returncode == 2)
    recs = read_lines(log4)
    check("on-usage: kind", recs[0]["status"] == "failed" and recs[0]["kind"] == "usage" and recs[0]["reason"] is None,
          json.dumps(recs[0]))

    # 7. ON default path ("1"): XDG state dir, 0700 dir / 0600 file
    state = os.path.join(tmp, "state7")
    r = run("probe", [sample], {"OMVA_USAGE_LOG": "1", "XDG_STATE_HOME": state})
    default_log = os.path.join(state, "omva", "usage.jsonl")
    check("on-default: exit 0", r.returncode == 0)
    check("on-default: file exists", os.path.isfile(default_log))
    if os.path.isfile(default_log):
        check("on-default: 1 line", len(read_lines(default_log)) == 1)
        if os.name != "nt":
            dmode = stat.S_IMODE(os.stat(os.path.join(state, "omva")).st_mode)
            fmode = stat.S_IMODE(os.stat(default_log).st_mode)
            check("on-default: dir 0700", dmode == 0o700, oct(dmode))
            check("on-default: file 0600", fmode == 0o600, oct(fmode))

    # 8. Unwritable target: run unaffected, one stderr line, exit code unchanged
    r = run("probe", [sample], {"OMVA_USAGE_LOG": "/proc/1/usage.jsonl"})
    check("unwritable: exit 0", r.returncode == 0)
    check("unwritable: stdout still valid JSON", bool(json.loads(r.stdout)))
    lines = [ln for ln in r.stderr.splitlines() if ln.startswith("usage record:")]
    check("unwritable: exactly one usage-record line", len(lines) == 1, r.stderr[:300])
    check("unwritable: line shape", lines and "not appended to" in lines[0] and "the run is unaffected" in lines[0])

    # 9. Log path named on the command line (the input itself): refused, file untouched
    before = hashlib.sha256(open(sample, "rb").read()).hexdigest()
    r = run("probe", [sample], {"OMVA_USAGE_LOG": sample})
    after = hashlib.sha256(open(sample, "rb").read()).hexdigest()
    check("named: exit 0", r.returncode == 0)
    check("named: refusal line", "it is a path this command line names" in r.stderr, r.stderr[:300])
    check("named: input untouched", before == after)

    # 10. Same refusal when the input is given as a relative path
    r = run("probe", ["sample.mp4"], {"OMVA_USAGE_LOG": sample}, cwd=SAMPLES)
    check("named-relative: refusal line", "it is a path this command line names" in r.stderr, r.stderr[:300])

    # 11. Relative log path: refused as not absolute, nothing created
    rel = os.path.join("rel-usage.jsonl")
    r = run("probe", [sample], {"OMVA_USAGE_LOG": "rel-dir/usage.jsonl"}, cwd=tmp)
    check("not-absolute: refusal line", "it is not an absolute path" in r.stderr, r.stderr[:300])
    check("not-absolute: exit 0", r.returncode == 0)
    check("not-absolute: nothing created", not os.path.exists(os.path.join(tmp, "rel-dir")))

    # 12. Log path is an existing directory: refused as not a regular file
    r = run("probe", [sample], {"OMVA_USAGE_LOG": tmp})
    check("not-regular: refusal line", "it is not a regular file" in r.stderr, r.stderr[:300])
    check("not-regular: exit 0", r.returncode == 0)

    # 13. cut / extract / join smoke runs: each tool's own line is the last
    # line of its run (child probe lines from entry/exit checks precede it)
    td = os.path.join(ROOT, "tests")
    runs = [
        ("cut", [os.path.join(td, "cut", "cut-src.mp4"), "--start", "1", "--duration", "2",
                 "--output", os.path.join(tmp, "cut-out.mp4")], ["--duration", "--output", "--start"]),
        ("extract", [sample, "--output", os.path.join(tmp, "ext-out.m4a")], ["--output"]),
        ("join", [os.path.join(td, "join", "seg-a.mp4"), os.path.join(td, "join", "seg-b.mp4"),
                  "--output", os.path.join(tmp, "join-out.mp4")], ["--output"]),
    ]
    for tool, args, want_flags in runs:
        lg = os.path.join(tmp, f"u5-{tool}.jsonl")
        r = run(tool, args, {"OMVA_USAGE_LOG": lg})
        check(f"smoke-{tool}: exit 0", r.returncode == 0, r.stderr[:200])
        recs = read_lines(lg)
        check(f"smoke-{tool}: own line last", recs and recs[-1]["tool"] == tool,
              str([x["tool"] for x in recs]))
        check(f"smoke-{tool}: completed", recs and recs[-1]["status"] == "completed")
        check(f"smoke-{tool}: flags", recs and recs[-1]["flags"] == want_flags,
              str(recs[-1]["flags"] if recs else None))
        check(f"smoke-{tool}: no values leak",
              "cut-src" not in open(lg).read() and "seg-a" not in open(lg).read())

    # 14. Unknown option is never recorded as a flag
    log6 = os.path.join(tmp, "u6.jsonl")
    r = run("probe", ["--bogus", sample], {"OMVA_USAGE_LOG": log6})
    recs = read_lines(log6)
    check("unknown-flag: one line", len(recs) == 1)
    check("unknown-flag: not in flags", "--bogus" not in recs[0]["flags"], str(recs[0]["flags"]))
    check("unknown-flag: not in line at all", "--bogus" not in open(log6).read())

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        return 1
    print("ALL USAGE TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
