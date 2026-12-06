# OMVA usage-report Specification (Aggregate View of the Usage Record) v0.1

Created 2026-12-06. The specification of usage-report, the read-only aggregate view of the local usage record that every component can keep (README, "Usage recording"; src/usage.rs). It serves Stage 0 of the roadmap ("usage records can be collected and aggregated by operation").

Status: Implemented (src/usage_report.rs). Acceptance tests: tests/usage_report/run_tests.py.

## 1. Role and Responsibility

- **Reads the usage record and reports aggregates.** Nothing else: it does not record, edit, rotate, or delete
- **Read-only.** The record file is opened for reading only and is never modified. usage-report creates no file
- **usage-report does not record its own runs**, whatever the value of `OMVA_USAGE_LOG`. Reading the record never changes it
- The format of the record file is not changed by this component. Its definition is the output of src/usage.rs

## 2. Input

### 2.1 Command line

`usage-report [--format json|xml|csv] [<usage.jsonl>]`

- `--format` selects the report format. The default is `json`
- `<usage.jsonl>` is the record file to read. When it is omitted, the file is chosen as follows:
  1. if `OMVA_USAGE_LOG` is set to a value other than empty, `0`, or `1`, that value is the path
  2. otherwise, the default path the recorder uses for `OMVA_USAGE_LOG=1` (`$XDG_STATE_HOME/omva/usage.jsonl`, or `~/.local/state/omva/usage.jsonl`; on Windows `%LOCALAPPDATA%\omva\usage.jsonl`)
- Reading does not require recording to be enabled

### 2.2 What counts as a record

The file is read as lines separated by LF. A line that contains only whitespace is a blank line. Every other line is a **record** if and only if it is a single JSON object with exactly these seven members, each exactly once, in any order:

| Member | Required type |
|---|---|
| `flags` | array of strings |
| `kind` | string or null |
| `reason` | string or null |
| `seconds` | non-negative number written without an exponent, with an integer part of at most 12 digits |
| `status` | the string `completed` or the string `failed` |
| `tool` | non-empty string |
| `version` | string |

Any other non-blank line (not JSON, not an object, a missing or extra member, a member of the wrong type, not UTF-8) is an **invalid line**. Invalid lines are never dropped silently: they are excluded from the aggregates, counted, and the line numbers (1-based) of the first 20 are listed in the report, with a flag that says whether the list was cut.

## 3. Aggregates

- **Totals** — runs, completed, failed, total seconds, mean seconds, over all records
- **Per tool** (grouped by `tool`, ordered by name) — runs, completed, failed, total seconds, mean seconds, and the failure counts of that tool by (`kind`, `reason`)
- **Failures overall** — the number of failed records by (`kind`, `reason`)

Failure rows are ordered by count, largest first; equal counts are ordered by kind and then reason, null before any string. A failed record whose kind and reason are both null forms its own row.

`flags` and `version` are validated but not aggregated in v0.1.

### 3.1 Arithmetic

Seconds are summed exactly, in microseconds as integers, from the decimal text of each record (a seventh or later decimal digit, which the recorder never writes, is rounded half up). The mean is the total divided by the number of runs, rounded half up to the microsecond. Seconds are always written with six decimals. The mean of zero runs is null (JSON) or absent (XML attribute omitted, CSV field empty).

## 4. Built-in Verification

Before reporting, the per-tool aggregation is checked against an independent second pass over the same bytes that keeps flat counters only (no grouping). All of the following must hold, and each is listed under `checks` in the report:

`lines`, `lines_accounted` (records + invalid + blank = lines), `blank_lines`, `records`, `invalid_lines`, `runs_sum_over_tools`, `completed_sum_over_tools`, `failed_sum_over_tools`, `completed_plus_failed`, `failure_counts_sum_over_tools`, `failure_counts_sum_overall`, `total_seconds_sum_over_tools`.

If any check does not hold, no report is written and the run ends with the structured error `verification_failed` / `aggregate_mismatch`.

## 5. Report

On success the report is written to standard output and the exit code is 0.

### 5.1 JSON

```json
{
  "input": { "path": "...", "lines": 3, "records": 2, "invalid_lines": 1, "blank_lines": 0, "invalid_line_numbers": [3], "invalid_line_numbers_truncated": false },
  "totals": { "runs": 2, "completed": 1, "failed": 1, "total_seconds": 0.020000, "mean_seconds": 0.010000 },
  "tools": [
    { "tool": "cut", "runs": 1, "completed": 0, "failed": 1, "total_seconds": 0.000000, "mean_seconds": 0.000000, "failures": [{ "kind": "io_error", "reason": "file_not_found", "count": 1 }] },
    { "tool": "probe", "runs": 1, "completed": 1, "failed": 0, "total_seconds": 0.020000, "mean_seconds": 0.020000, "failures": [] }
  ],
  "failures": [
    { "kind": "io_error", "reason": "file_not_found", "count": 1 }
  ],
  "verified": true,
  "checks": [
    { "name": "lines", "expected": "3", "actual": "3", "ok": true }
  ]
}
```

(`checks` is shortened here; the report lists all twelve.)

### 5.2 XML

Root element `usage-report` with the attribute `verified`. Children, in order: `input` (attributes as in JSON; one `invalid_line number="…"` child per listed line), `totals`, `tools` (one `tool name="…"` per tool, with `failure` children), `failures` (`failure` children), `checks` (`check` children). A null kind, reason, or mean is expressed by omitting the attribute.

### 5.3 CSV

No header row. The first field of each row is the row type; rows appear in this order:

| Row | Fields after the row type |
|---|---|
| `input` | path, lines, records, invalid_lines, blank_lines, invalid_line_numbers_truncated |
| `invalid_line` | line number (one row per listed line) |
| `totals` | runs, completed, failed, total_seconds, mean_seconds |
| `tool` | tool, runs, completed, failed, total_seconds, mean_seconds |
| `tool_failure` | tool, kind, reason, count |
| `failure` | kind, reason, count |
| `check` | name, expected, actual, ok |
| `verified` | `true` |

A null kind, reason, or mean is an empty field.

## 6. Errors

Exit codes and the manner of input/output are unified with the existing components: success 0 / structured error 1 (JSON on stderr, nothing on stdout) / a syntax error in the arguments shows the usage line and exits 2.

| Category | Code | Condition |
|---|---|---|
| `io_error` | `file_not_found` | The record file does not exist |
| `io_error` | `not_a_regular_file` | The path is not a regular file (for example a directory) |
| `io_error` | `io_error` | The file cannot be opened or read |
| `invalid_argument` | `no_default_path` | No file was named and the default location cannot be determined |
| `verification_failed` | `aggregate_mismatch` | A check of §4 does not hold |

Usage errors (exit 2, the single line `Usage: usage-report [--format json|xml|csv] [<usage.jsonl>]` on stderr): an unknown `--format` value, `--format` without a value, any other option starting with `--`, more than one input file.

An empty record file is not an error: the report has zero runs.

## 7. Open Questions

Not decided in v0.1; recorded here so they are not lost.

1. Aggregation by `flags` (which options are used how often) and by `version`
2. Filtering (for example, one tool only) and merging several record files
3. Whether a record with an unknown extra member should be accepted when the record format gains a field in the future (v0.1 counts it as an invalid line)
4. Statistics of elapsed time other than the mean (median, maximum)
