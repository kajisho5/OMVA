//! usage-report: read-only aggregate view of the local usage record.
//!
//! Reads the JSONL file written by `usage.rs` (one object per line with
//! exactly the seven fields flags / kind / reason / seconds / status /
//! tool / version) and reports, per tool: the number of runs, the
//! completed/failed split, the failure counts by kind/reason, and the mean
//! elapsed time. The record file is only ever opened for reading; this
//! component never writes to it and does not record its own runs.
//!
//! Lines that are not a valid usage record are never dropped silently:
//! they are counted and their line numbers are listed in the report.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

#[path = "usage.rs"]
mod usage;

// ---------------- error type ----------------

pub struct PErr {
    pub code: String,
    pub category: String,
    pub message: String,
}

impl PErr {
    fn new(category: &str, code: &str, message: impl Into<String>) -> Self {
        PErr {
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
        }
    }
}

pub type R<T> = Result<T, PErr>;

pub fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
}
pub fn invalid_argument(code: &str, msg: &str) -> PErr {
    PErr::new("invalid_argument", code, msg)
}
pub fn verification_failed(code: &str, msg: &str) -> PErr {
    PErr::new("verification_failed", code, msg)
}

fn err_json_spaced(e: &PErr) -> String {
    format!(
        "{{\"error\": {{\"code\": \"{}\", \"category\": \"{}\", \"message\": \"{}\"}}}}",
        json_escape(&e.code),
        json_escape(&e.category),
        json_escape(&e.message)
    )
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            // Other C0 control characters cannot be represented in XML 1.0.
            c if (c as u32) < 0x20 => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

struct CheckResult {
    name: String,
    expected: String,
    actual: String,
    ok: bool,
}

// ---------------- minimal JSON reader ----------------
//
// Just enough JSON to validate one usage-record line. Numbers keep their
// source text so that `seconds` can be summed exactly (no binary floating
// point in the totals).

enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct JsonReader<'a> {
    s: &'a [u8],
    i: usize,
    depth: usize,
}

const MAX_JSON_DEPTH: usize = 16;

impl<'a> JsonReader<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() {
            match self.s[self.i] {
                b' ' | b'\t' | b'\r' | b'\n' => self.i += 1,
                _ => break,
            }
        }
    }

    fn eat(&mut self, lit: &[u8]) -> bool {
        if self.s[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.ws();
        let c = *self.s.get(self.i)?;
        match c {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Json::Str),
            b'n' => {
                if self.eat(b"null") {
                    Some(Json::Null)
                } else {
                    None
                }
            }
            b't' => {
                if self.eat(b"true") {
                    Some(Json::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.eat(b"false") {
                    Some(Json::Bool(false))
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        let int_start = self.i;
        let n = self.digits();
        if n == 0 {
            return None;
        }
        if n > 1 && self.s[int_start] == b'0' {
            return None; // leading zero
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        Some(Json::Num(text.to_string()))
    }

    fn hex4(&mut self) -> Option<u32> {
        let h = self.s.get(self.i..self.i + 4)?;
        let t = std::str::from_utf8(h).ok()?;
        if !t.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(t, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        // self.s[self.i] == b'"'
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self.s.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.s.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{0008}',
                        b'f' => '\u{000C}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi) {
                                if !self.eat(b"\\u") {
                                    return None;
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return None;
                                }
                                char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))?
                            } else {
                                char::from_u32(hi)?
                            }
                        }
                        _ => return None,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return None,
                c => out.push(c),
            }
        }
        String::from_utf8(out).ok()
    }

    fn array(&mut self) -> Option<Json> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return None;
        }
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.s.get(self.i) == Some(&b']') {
            self.i += 1;
            self.depth -= 1;
            return Some(Json::Arr(items));
        }
        loop {
            items.push(self.value()?);
            self.ws();
            match self.s.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        self.depth -= 1;
        Some(Json::Arr(items))
    }

    fn object(&mut self) -> Option<Json> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return None;
        }
        self.i += 1;
        let mut members: Vec<(String, Json)> = Vec::new();
        self.ws();
        if self.s.get(self.i) == Some(&b'}') {
            self.i += 1;
            self.depth -= 1;
            return Some(Json::Obj(members));
        }
        loop {
            self.ws();
            if self.s.get(self.i) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.ws();
            if self.s.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            let val = self.value()?;
            members.push((key, val));
            self.ws();
            match self.s.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        self.depth -= 1;
        Some(Json::Obj(members))
    }
}

fn parse_json_line(line: &[u8]) -> Option<Json> {
    let mut r = JsonReader {
        s: line,
        i: 0,
        depth: 0,
    };
    let v = r.value()?;
    r.ws();
    if r.i != line.len() {
        return None;
    }
    Some(v)
}

// ---------------- usage record ----------------

const MICRO: u128 = 1_000_000;

struct Record {
    tool: String,
    completed: bool,
    kind: Option<String>,
    reason: Option<String>,
    micros: u128,
}

/// Exact conversion of a non-negative JSON number without an exponent to
/// microseconds, rounding half up at the seventh fractional digit.
/// Returns None for a negative number, a number with an exponent, or an
/// integer part longer than 12 digits (none of which the recorder writes).
fn seconds_to_micros(text: &str) -> Option<u128> {
    if text.starts_with('-') || text.contains('e') || text.contains('E') {
        return None;
    }
    let (int_part, frac_part) = match text.find('.') {
        Some(p) => (&text[..p], &text[p + 1..]),
        None => (text, ""),
    };
    if int_part.is_empty() || int_part.len() > 12 {
        return None;
    }
    let mut micros: u128 = int_part.parse::<u128>().ok()? * MICRO;
    let fb = frac_part.as_bytes();
    let mut scale = MICRO / 10;
    for b in fb.iter().take(6) {
        micros += (*b - b'0') as u128 * scale;
        scale /= 10;
    }
    if fb.len() > 6 && fb[6] >= b'5' {
        micros += 1;
    }
    Some(micros)
}

fn opt_string(v: &Json) -> Option<Option<String>> {
    match v {
        Json::Null => Some(None),
        Json::Str(s) => Some(Some(s.clone())),
        _ => None,
    }
}

/// A line is a usage record only if it is a JSON object with exactly the
/// seven fields the recorder writes, each of the type the recorder writes.
fn to_record(v: &Json) -> Option<Record> {
    let members = match v {
        Json::Obj(m) => m,
        _ => return None,
    };
    if members.len() != 7 {
        return None;
    }
    let mut flags_ok = false;
    let mut kind: Option<Option<String>> = None;
    let mut reason: Option<Option<String>> = None;
    let mut micros: Option<u128> = None;
    let mut completed: Option<bool> = None;
    let mut tool: Option<String> = None;
    let mut version_ok = false;

    for (k, val) in members {
        match k.as_str() {
            "flags" => {
                if flags_ok {
                    return None;
                }
                match val {
                    Json::Arr(items) => {
                        if !items.iter().all(|x| matches!(x, Json::Str(_))) {
                            return None;
                        }
                    }
                    _ => return None,
                }
                flags_ok = true;
            }
            "kind" => {
                if kind.is_some() {
                    return None;
                }
                kind = Some(opt_string(val)?);
            }
            "reason" => {
                if reason.is_some() {
                    return None;
                }
                reason = Some(opt_string(val)?);
            }
            "seconds" => {
                if micros.is_some() {
                    return None;
                }
                match val {
                    Json::Num(t) => micros = Some(seconds_to_micros(t)?),
                    _ => return None,
                }
            }
            "status" => {
                if completed.is_some() {
                    return None;
                }
                match val {
                    Json::Str(s) if s == "completed" => completed = Some(true),
                    Json::Str(s) if s == "failed" => completed = Some(false),
                    _ => return None,
                }
            }
            "tool" => {
                if tool.is_some() {
                    return None;
                }
                match val {
                    Json::Str(s) if !s.is_empty() => tool = Some(s.clone()),
                    _ => return None,
                }
            }
            "version" => {
                if version_ok {
                    return None;
                }
                match val {
                    Json::Str(_) => version_ok = true,
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    if !flags_ok || !version_ok {
        return None;
    }
    Some(Record {
        tool: tool?,
        completed: completed?,
        kind: kind?,
        reason: reason?,
        micros: micros?,
    })
}

// ---------------- aggregation ----------------

type FailKey = (Option<String>, Option<String>);

#[derive(Default)]
struct ToolAgg {
    runs: u64,
    completed: u64,
    failed: u64,
    micros: u128,
    failures: BTreeMap<FailKey, u64>,
}

const MAX_LISTED_INVALID: usize = 20;

struct ReportData {
    path: String,
    lines: u64,
    blank_lines: u64,
    records: u64,
    invalid_lines: u64,
    invalid_line_numbers: Vec<u64>,
    runs: u64,
    completed: u64,
    failed: u64,
    micros: u128,
    tools: Vec<(String, ToolAgg)>,
    failures: Vec<(FailKey, u64)>,
    checks: Vec<CheckResult>,
}

fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    // A trailing newline terminates the last line; it does not start a new one.
    if lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines
}

fn is_blank(line: &[u8]) -> bool {
    line.iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

/// Failure rows ordered by count (largest first), then kind, then reason.
fn sorted_failures(map: &BTreeMap<FailKey, u64>) -> Vec<(FailKey, u64)> {
    let mut v: Vec<(FailKey, u64)> = map.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

fn aggregate(path: &str, data: &[u8]) -> R<ReportData> {
    let lines = split_lines(data);

    // Primary pass: per-tool aggregation.
    let mut tools: BTreeMap<String, ToolAgg> = BTreeMap::new();
    let mut all_failures: BTreeMap<FailKey, u64> = BTreeMap::new();
    let mut blank_lines: u64 = 0;
    let mut records: u64 = 0;
    let mut invalid_lines: u64 = 0;
    let mut invalid_line_numbers: Vec<u64> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        if is_blank(line) {
            blank_lines += 1;
            continue;
        }
        let rec = parse_json_line(line).and_then(|v| to_record(&v));
        match rec {
            Some(r) => {
                records += 1;
                let agg = tools.entry(r.tool).or_default();
                agg.runs += 1;
                agg.micros += r.micros;
                if r.completed {
                    agg.completed += 1;
                } else {
                    agg.failed += 1;
                    let key = (r.kind, r.reason);
                    *agg.failures.entry(key.clone()).or_insert(0) += 1;
                    *all_failures.entry(key).or_insert(0) += 1;
                }
            }
            None => {
                invalid_lines += 1;
                if invalid_line_numbers.len() < MAX_LISTED_INVALID {
                    invalid_line_numbers.push(idx as u64 + 1);
                }
            }
        }
    }

    // Verification pass: an independent flat recount of the same bytes,
    // with no per-tool grouping. The grouped totals must add up to it.
    let mut v_lines: u64 = 0;
    let mut v_blank: u64 = 0;
    let mut v_records: u64 = 0;
    let mut v_invalid: u64 = 0;
    let mut v_completed: u64 = 0;
    let mut v_failed: u64 = 0;
    let mut v_micros: u128 = 0;
    for line in data.split(|b| *b == b'\n') {
        v_lines += 1;
        if is_blank(line) {
            v_blank += 1;
            continue;
        }
        match parse_json_line(line).and_then(|v| to_record(&v)) {
            Some(r) => {
                v_records += 1;
                v_micros += r.micros;
                if r.completed {
                    v_completed += 1;
                } else {
                    v_failed += 1;
                }
            }
            None => v_invalid += 1,
        }
    }
    // The flat split counts the empty piece after a trailing newline (or an
    // empty file) as one blank line; take it back out.
    if data.is_empty() || data.ends_with(b"\n") {
        v_lines -= 1;
        v_blank -= 1;
    }

    let runs: u64 = tools.values().map(|t| t.runs).sum();
    let completed: u64 = tools.values().map(|t| t.completed).sum();
    let failed: u64 = tools.values().map(|t| t.failed).sum();
    let micros: u128 = tools.values().map(|t| t.micros).sum();
    let tool_failure_sum: u64 = tools
        .values()
        .map(|t| t.failures.values().sum::<u64>())
        .sum();
    let all_failure_sum: u64 = all_failures.values().sum();

    let mut checks: Vec<CheckResult> = Vec::new();
    let mut add = |name: &str, expected: String, actual: String| {
        let ok = expected == actual;
        checks.push(CheckResult {
            name: name.to_string(),
            expected,
            actual,
            ok,
        });
    };
    add("lines", v_lines.to_string(), (lines.len() as u64).to_string());
    add(
        "lines_accounted",
        (lines.len() as u64).to_string(),
        (records + invalid_lines + blank_lines).to_string(),
    );
    add("blank_lines", v_blank.to_string(), blank_lines.to_string());
    add("records", v_records.to_string(), records.to_string());
    add(
        "invalid_lines",
        v_invalid.to_string(),
        invalid_lines.to_string(),
    );
    add("runs_sum_over_tools", v_records.to_string(), runs.to_string());
    add(
        "completed_sum_over_tools",
        v_completed.to_string(),
        completed.to_string(),
    );
    add(
        "failed_sum_over_tools",
        v_failed.to_string(),
        failed.to_string(),
    );
    add(
        "completed_plus_failed",
        runs.to_string(),
        (completed + failed).to_string(),
    );
    add(
        "failure_counts_sum_over_tools",
        v_failed.to_string(),
        tool_failure_sum.to_string(),
    );
    add(
        "failure_counts_sum_overall",
        v_failed.to_string(),
        all_failure_sum.to_string(),
    );
    add(
        "total_seconds_sum_over_tools",
        fmt_micros(v_micros),
        fmt_micros(micros),
    );

    if let Some(bad) = checks.iter().find(|c| !c.ok) {
        return Err(verification_failed(
            "aggregate_mismatch",
            &format!(
                "aggregate verification failed: {} expected {} but got {}",
                bad.name, bad.expected, bad.actual
            ),
        ));
    }

    Ok(ReportData {
        path: path.to_string(),
        lines: lines.len() as u64,
        blank_lines,
        records,
        invalid_lines,
        invalid_line_numbers,
        runs,
        completed,
        failed,
        micros,
        failures: sorted_failures(&all_failures),
        tools: tools.into_iter().collect(),
        checks,
    })
}

// ---------------- number formatting ----------------

/// Microseconds as seconds with exactly six decimals.
fn fmt_micros(m: u128) -> String {
    format!("{}.{:06}", m / MICRO, m % MICRO)
}

/// Mean in microseconds, rounded half up. None when there are no runs.
fn mean_micros(total: u128, runs: u64) -> Option<u128> {
    if runs == 0 {
        return None;
    }
    let n = runs as u128;
    Some((total * 2 + n) / (n * 2))
}

// ---------------- rendering ----------------

fn json_opt_str(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_string(),
    }
}

fn json_opt_micros(v: Option<u128>) -> String {
    match v {
        Some(m) => fmt_micros(m),
        None => "null".to_string(),
    }
}

fn json_failure_list(list: &[(FailKey, u64)]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|((kind, reason), count)| {
            format!(
                "{{ \"kind\": {}, \"reason\": {}, \"count\": {} }}",
                json_opt_str(kind),
                json_opt_str(reason),
                count
            )
        })
        .collect();
    items.join(", ")
}

fn render_json(d: &ReportData) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    let nums: Vec<String> = d.invalid_line_numbers.iter().map(|n| n.to_string()).collect();
    s.push_str(&format!(
        "  \"input\": {{ \"path\": \"{}\", \"lines\": {}, \"records\": {}, \"invalid_lines\": {}, \"blank_lines\": {}, \"invalid_line_numbers\": [{}], \"invalid_line_numbers_truncated\": {} }},\n",
        json_escape(&d.path),
        d.lines,
        d.records,
        d.invalid_lines,
        d.blank_lines,
        nums.join(", "),
        d.invalid_lines > d.invalid_line_numbers.len() as u64
    ));
    s.push_str(&format!(
        "  \"totals\": {{ \"runs\": {}, \"completed\": {}, \"failed\": {}, \"total_seconds\": {}, \"mean_seconds\": {} }},\n",
        d.runs,
        d.completed,
        d.failed,
        fmt_micros(d.micros),
        json_opt_micros(mean_micros(d.micros, d.runs))
    ));
    if d.tools.is_empty() {
        s.push_str("  \"tools\": [],\n");
    } else {
        s.push_str("  \"tools\": [\n");
        for (i, (name, t)) in d.tools.iter().enumerate() {
            s.push_str(&format!(
                "    {{ \"tool\": \"{}\", \"runs\": {}, \"completed\": {}, \"failed\": {}, \"total_seconds\": {}, \"mean_seconds\": {}, \"failures\": [{}] }}{}\n",
                json_escape(name),
                t.runs,
                t.completed,
                t.failed,
                fmt_micros(t.micros),
                json_opt_micros(mean_micros(t.micros, t.runs)),
                json_failure_list(&sorted_failures(&t.failures)),
                if i + 1 < d.tools.len() { "," } else { "" }
            ));
        }
        s.push_str("  ],\n");
    }
    if d.failures.is_empty() {
        s.push_str("  \"failures\": [],\n");
    } else {
        s.push_str("  \"failures\": [\n");
        for (i, ((kind, reason), count)) in d.failures.iter().enumerate() {
            s.push_str(&format!(
                "    {{ \"kind\": {}, \"reason\": {}, \"count\": {} }}{}\n",
                json_opt_str(kind),
                json_opt_str(reason),
                count,
                if i + 1 < d.failures.len() { "," } else { "" }
            ));
        }
        s.push_str("  ],\n");
    }
    s.push_str("  \"verified\": true,\n");
    s.push_str("  \"checks\": [\n");
    for (i, c) in d.checks.iter().enumerate() {
        s.push_str(&format!(
            "    {{ \"name\": \"{}\", \"expected\": \"{}\", \"actual\": \"{}\", \"ok\": {} }}{}\n",
            json_escape(&c.name),
            json_escape(&c.expected),
            json_escape(&c.actual),
            c.ok,
            if i + 1 < d.checks.len() { "," } else { "" }
        ));
    }
    s.push_str("  ]\n");
    s.push('}');
    s
}

fn xml_failure_attrs(kind: &Option<String>, reason: &Option<String>, count: u64) -> String {
    let mut a = String::new();
    if let Some(k) = kind {
        a.push_str(&format!(" kind=\"{}\"", xml_escape(k)));
    }
    if let Some(r) = reason {
        a.push_str(&format!(" reason=\"{}\"", xml_escape(r)));
    }
    a.push_str(&format!(" count=\"{}\"", count));
    a
}

fn render_xml(d: &ReportData) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<usage-report verified=\"true\">\n");

    let input_open = format!(
        "  <input path=\"{}\" lines=\"{}\" records=\"{}\" invalid_lines=\"{}\" blank_lines=\"{}\" invalid_line_numbers_truncated=\"{}\"",
        xml_escape(&d.path),
        d.lines,
        d.records,
        d.invalid_lines,
        d.blank_lines,
        d.invalid_lines > d.invalid_line_numbers.len() as u64
    );
    if d.invalid_line_numbers.is_empty() {
        s.push_str(&input_open);
        s.push_str("/>\n");
    } else {
        s.push_str(&input_open);
        s.push_str(">\n");
        for n in &d.invalid_line_numbers {
            s.push_str(&format!("    <invalid_line number=\"{}\"/>\n", n));
        }
        s.push_str("  </input>\n");
    }

    let mut totals = format!(
        "  <totals runs=\"{}\" completed=\"{}\" failed=\"{}\" total_seconds=\"{}\"",
        d.runs,
        d.completed,
        d.failed,
        fmt_micros(d.micros)
    );
    if let Some(m) = mean_micros(d.micros, d.runs) {
        totals.push_str(&format!(" mean_seconds=\"{}\"", fmt_micros(m)));
    }
    totals.push_str("/>\n");
    s.push_str(&totals);

    if d.tools.is_empty() {
        s.push_str("  <tools/>\n");
    } else {
        s.push_str("  <tools>\n");
        for (name, t) in &d.tools {
            let mut line = format!(
                "    <tool name=\"{}\" runs=\"{}\" completed=\"{}\" failed=\"{}\" total_seconds=\"{}\"",
                xml_escape(name),
                t.runs,
                t.completed,
                t.failed,
                fmt_micros(t.micros)
            );
            if let Some(m) = mean_micros(t.micros, t.runs) {
                line.push_str(&format!(" mean_seconds=\"{}\"", fmt_micros(m)));
            }
            let fl = sorted_failures(&t.failures);
            if fl.is_empty() {
                line.push_str("/>\n");
                s.push_str(&line);
            } else {
                line.push_str(">\n");
                s.push_str(&line);
                for ((kind, reason), count) in &fl {
                    s.push_str(&format!(
                        "      <failure{}/>\n",
                        xml_failure_attrs(kind, reason, *count)
                    ));
                }
                s.push_str("    </tool>\n");
            }
        }
        s.push_str("  </tools>\n");
    }

    if d.failures.is_empty() {
        s.push_str("  <failures/>\n");
    } else {
        s.push_str("  <failures>\n");
        for ((kind, reason), count) in &d.failures {
            s.push_str(&format!(
                "    <failure{}/>\n",
                xml_failure_attrs(kind, reason, *count)
            ));
        }
        s.push_str("  </failures>\n");
    }

    s.push_str("  <checks>\n");
    for c in &d.checks {
        s.push_str(&format!(
            "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
            xml_escape(&c.name),
            xml_escape(&c.expected),
            xml_escape(&c.actual),
            c.ok
        ));
    }
    s.push_str("  </checks>\n");
    s.push_str("</usage-report>");
    s
}

fn csv_opt(v: &Option<String>) -> String {
    match v {
        Some(s) => csv_escape(s),
        None => String::new(),
    }
}

fn csv_opt_micros(v: Option<u128>) -> String {
    match v {
        Some(m) => fmt_micros(m),
        None => String::new(),
    }
}

fn render_csv(d: &ReportData) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "input,{},{},{},{},{},{}",
        csv_escape(&d.path),
        d.lines,
        d.records,
        d.invalid_lines,
        d.blank_lines,
        d.invalid_lines > d.invalid_line_numbers.len() as u64
    ));
    for n in &d.invalid_line_numbers {
        lines.push(format!("invalid_line,{}", n));
    }
    lines.push(format!(
        "totals,{},{},{},{},{}",
        d.runs,
        d.completed,
        d.failed,
        fmt_micros(d.micros),
        csv_opt_micros(mean_micros(d.micros, d.runs))
    ));
    for (name, t) in &d.tools {
        lines.push(format!(
            "tool,{},{},{},{},{},{}",
            csv_escape(name),
            t.runs,
            t.completed,
            t.failed,
            fmt_micros(t.micros),
            csv_opt_micros(mean_micros(t.micros, t.runs))
        ));
    }
    for (name, t) in &d.tools {
        for ((kind, reason), count) in &sorted_failures(&t.failures) {
            lines.push(format!(
                "tool_failure,{},{},{},{}",
                csv_escape(name),
                csv_opt(kind),
                csv_opt(reason),
                count
            ));
        }
    }
    for ((kind, reason), count) in &d.failures {
        lines.push(format!(
            "failure,{},{},{}",
            csv_opt(kind),
            csv_opt(reason),
            count
        ));
    }
    for c in &d.checks {
        lines.push(format!(
            "check,{},{},{},{}",
            csv_escape(&c.name),
            csv_escape(&c.expected),
            csv_escape(&c.actual),
            c.ok
        ));
    }
    lines.push("verified,true".to_string());
    lines.join("\n")
}

// ---------------- argument parsing ----------------

struct Args {
    format: String,
    input: Option<String>,
}

fn parse_args(args: &[String]) -> Option<Args> {
    let mut format = "json".to_string();
    let mut input: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--format" => {
                i += 1;
                let v = args.get(i)?;
                if v != "json" && v != "xml" && v != "csv" {
                    return None;
                }
                format = v.clone();
            }
            s if s.starts_with("--") => {
                return None;
            }
            _ => {
                if input.is_some() {
                    return None;
                }
                input = Some(a.clone());
            }
        }
        i += 1;
    }
    Some(Args { format, input })
}

/// The record file to read when none is named on the command line: the
/// path in OMVA_USAGE_LOG if it names one, otherwise the default path the
/// recorder uses for OMVA_USAGE_LOG=1. Reading does not require recording
/// to be enabled.
fn resolve_input(args: &Args) -> R<String> {
    if let Some(p) = &args.input {
        return Ok(p.clone());
    }
    let raw = std::env::var("OMVA_USAGE_LOG").unwrap_or_default();
    let val = raw.trim();
    if !val.is_empty() && val != "0" && val != "1" {
        return Ok(val.to_string());
    }
    match usage::default_log_path() {
        Some(p) => Ok(p.to_string_lossy().to_string()),
        None => Err(invalid_argument(
            "no_default_path",
            "no usage record file was named and the default location cannot be determined",
        )),
    }
}

fn read_record_file(path: &str) -> R<Vec<u8>> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(io_err(
            "file_not_found",
            &format!("usage record file not found: {}", path),
        ));
    }
    if !p.is_file() {
        return Err(io_err(
            "not_a_regular_file",
            &format!("usage record path is not a regular file: {}", path),
        ));
    }
    // Opened for reading only; the record file is never modified.
    let mut f = fs::File::open(p).map_err(|e| {
        io_err(
            "io_error",
            &format!("failed to open usage record file: {}", e),
        )
    })?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).map_err(|e| {
        io_err(
            "io_error",
            &format!("failed to read usage record file: {}", e),
        )
    })?;
    Ok(data)
}

fn run(args: &Args) -> R<String> {
    let path = resolve_input(args)?;
    let data = read_record_file(&path)?;
    let report = aggregate(&path, &data)?;
    Ok(match args.format.as_str() {
        "xml" => render_xml(&report),
        "csv" => render_csv(&report),
        _ => render_json(&report),
    })
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn real_main() -> i32 {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Some(a) => a,
        None => {
            eprintln!("Usage: usage-report [--format json|xml|csv] [<usage.jsonl>]");
            return 2;
        }
    };

    match run(&args) {
        Ok(report) => {
            println!("{}", report);
            0
        }
        Err(e) => {
            eprintln!("{}", err_json_spaced(&e));
            1
        }
    }
}
