//! Local, opt-in usage record (telemetry).
//!
//! Off by default: nothing is recorded unless the environment variable
//! `OMVA_USAGE_LOG` is set to a value other than empty or `0`. Everything
//! recorded stays local (a single JSONL file on disk); no network access is
//! ever performed. Only coarse, non-identifying facts are recorded: the
//! tool name, its version, success/failure status, a small closed set of
//! error "kind"/"reason" codes (never free text, never file paths or
//! argument values), the flag *names* the caller passed (never their
//! values), and elapsed time. This module is designed to never affect the
//! run it instruments: every fallible operation here is handled, `Drop`
//! never panics, and the run's own stdout/stderr/exit code are untouched
//! aside from a single diagnostic line on stderr when a usage record
//! cannot be written.

use std::env;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub struct Usage {
    tool: &'static str,
    start: Instant,
    args: Vec<String>,
    defined_flags: &'static [&'static str],
    files: Vec<String>,
    kind: Option<String>,
    reason: Option<String>,
    end_set: bool,
    log_path: Option<PathBuf>,
}

fn is_valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn sanitize(s: &str) -> Option<String> {
    if is_valid_token(s) {
        Some(s.to_string())
    } else {
        None
    }
}

fn normalize_path(p: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(p) {
        return canon;
    }
    if !p.exists() {
        if let Some(parent) = p.parent() {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            if let Ok(canon_parent) = fs::canonicalize(parent) {
                if let Some(name) = p.file_name() {
                    return canon_parent.join(name);
                }
                return canon_parent;
            }
        }
    }
    p.to_path_buf()
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let as_ = a.to_string_lossy().to_lowercase();
        let bs = b.to_string_lossy().to_lowercase();
        as_ == bs
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn default_log_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            if !local.is_empty() {
                return Some(PathBuf::from(local).join("omva").join("usage.jsonl"));
            }
        }
        if let Ok(home) = env::var("USERPROFILE") {
            if !home.is_empty() {
                return Some(PathBuf::from(home).join("omva").join("usage.jsonl"));
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = env::var("XDG_STATE_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join("omva").join("usage.jsonl"));
            }
        }
        if let Ok(home) = env::var("HOME") {
            if !home.is_empty() {
                return Some(
                    PathBuf::from(home)
                        .join(".local")
                        .join("state")
                        .join("omva")
                        .join("usage.jsonl"),
                );
            }
        }
        None
    }
}

fn resolve_configured_path() -> Option<PathBuf> {
    let raw = env::var("OMVA_USAGE_LOG").ok()?;
    let val = raw.trim();
    if val.is_empty() || val == "0" {
        return None;
    }
    if val == "1" {
        default_log_path()
    } else {
        Some(PathBuf::from(val.to_string()))
    }
}

fn guard_path(path: &Path, args: &[String]) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("it is not an absolute path".to_string());
    }

    let normalized = normalize_path(path);

    for tok in args {
        if tok.is_empty() || tok == "-" {
            continue;
        }
        let candidate = PathBuf::from(tok);
        let norm_candidate = normalize_path(&candidate);
        if paths_equal(&normalized, &norm_candidate) {
            return Err("it is a path this command line names".to_string());
        }
        if let Some(eq_pos) = tok.find('=') {
            let after = &tok[eq_pos + 1..];
            if !after.is_empty() && after != "-" {
                let candidate2 = PathBuf::from(after);
                let norm_candidate2 = normalize_path(&candidate2);
                if paths_equal(&normalized, &norm_candidate2) {
                    return Err("it is a path this command line names".to_string());
                }
            }
        }
    }

    if path.exists() {
        match fs::metadata(path) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err("it is not a regular file".to_string());
                }
            }
            Err(_) => {
                // If we cannot stat it, treat as not a regular file to be safe.
                return Err("it is not a regular file".to_string());
            }
        }
    }

    Ok(())
}

fn err_line(msg: String) {
    let _ = writeln!(std::io::stderr(), "{}", msg);
}

impl Usage {
    pub fn start(tool: &'static str, defined_flags: &'static [&'static str]) -> Usage {
        let args: Vec<String> = env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
        let start = Instant::now();

        let log_path = match resolve_configured_path() {
            Some(p) => p,
            None => {
                return Usage {
                    tool,
                    start,
                    args,
                    defined_flags,
                    files: Vec::new(),
                    kind: None,
                    reason: None,
                    end_set: false,
                    log_path: None,
                };
            }
        };

        match guard_path(&log_path, &args) {
            Ok(()) => Usage {
                tool,
                start,
                args,
                defined_flags,
                files: Vec::new(),
                kind: None,
                reason: None,
                end_set: false,
                log_path: Some(log_path),
            },
            Err(reason) => {
                err_line(format!(
                    "usage record: OMVA_USAGE_LOG names a file this run does not append to: {}; no usage record is written, and the run is unaffected",
                    reason
                ));
                Usage {
                    tool,
                    start,
                    args,
                    defined_flags,
                    files: Vec::new(),
                    kind: None,
                    reason: None,
                    end_set: false,
                    log_path: None,
                }
            }
        }
    }

    pub fn set_files(&mut self, paths: &[&str]) {
        self.files = paths.iter().map(|s| s.to_string()).collect();
    }

    pub fn set_end(&mut self, kind: &str, reason: Option<&str>) {
        self.kind = sanitize(kind);
        self.reason = reason.and_then(sanitize);
        self.end_set = true;
    }

    fn collect_flags(&self) -> Vec<String> {
        let mut flags: Vec<String> = Vec::new();
        for tok in &self.args {
            if tok == "--" {
                break;
            }
            if !tok.starts_with('-') {
                continue;
            }
            let name = match tok.find('=') {
                Some(idx) => &tok[..idx],
                None => tok.as_str(),
            };
            if self.defined_flags.contains(&name) {
                flags.push(name.to_string());
            }
        }
        flags.sort();
        flags.dedup();
        flags
    }

    fn write_record(&self, status: &str, kind: Option<&str>, reason: Option<&str>) {
        let log_path = match &self.log_path {
            Some(p) => p.clone(),
            None => return,
        };

        let normalized_log = normalize_path(&log_path);
        for f in &self.files {
            if f.is_empty() {
                continue;
            }
            let norm_f = normalize_path(Path::new(f));
            if paths_equal(&normalized_log, &norm_f) {
                err_line(format!(
                    "usage record: not appended to {} ({}); the run is unaffected",
                    log_path.display(),
                    "it is one of this run's inputs or outputs"
                ));
                return;
            }
        }

        if let Some(parent) = log_path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                if let Err(e) = create_dir_all_with_mode(parent) {
                    err_line(format!(
                        "usage record: not appended to {} ({}); the run is unaffected",
                        log_path.display(),
                        e
                    ));
                    return;
                }
            }
        }

        let elapsed = self.start.elapsed().as_secs_f64();
        let seconds = (elapsed * 100.0).round() / 100.0;

        let flags = self.collect_flags();
        let line = build_json_line(self.tool, status, kind, reason, &flags, seconds);

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            opts.mode(0o600);
        }

        match opts.open(&log_path) {
            Ok(mut f) => {
                if let Err(e) = writeln!(f, "{}", line) {
                    err_line(format!(
                        "usage record: not appended to {} ({}); the run is unaffected",
                        log_path.display(),
                        e
                    ));
                }
            }
            Err(e) => {
                err_line(format!(
                    "usage record: not appended to {} ({}); the run is unaffected",
                    log_path.display(),
                    e
                ));
            }
        }
    }
}

#[cfg(unix)]
fn create_dir_all_with_mode(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            create_dir_all_with_mode(parent)?;
        }
    }
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) => {
            if path.exists() {
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

#[cfg(not(unix))]
fn create_dir_all_with_mode(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn format_seconds(seconds: f64) -> String {
    let mut s = format!("{:.2}", seconds);
    // Trim trailing zeros but keep at least one decimal digit.
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.push('0');
        }
    }
    s
}

fn build_json_line(
    tool: &str,
    status: &str,
    kind: Option<&str>,
    reason: Option<&str>,
    flags: &[String],
    seconds: f64,
) -> String {
    let mut out = String::new();
    out.push('{');

    out.push_str("\"flags\":[");
    for (i, f) in flags.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&json_escape(f));
        out.push('"');
    }
    out.push(']');

    out.push_str(",\"kind\":");
    match kind {
        Some(k) => {
            out.push('"');
            out.push_str(&json_escape(k));
            out.push('"');
        }
        None => out.push_str("null"),
    }

    out.push_str(",\"reason\":");
    match reason {
        Some(r) => {
            out.push('"');
            out.push_str(&json_escape(r));
            out.push('"');
        }
        None => out.push_str("null"),
    }

    out.push_str(",\"seconds\":");
    out.push_str(&format_seconds(seconds));

    out.push_str(",\"status\":\"");
    out.push_str(&json_escape(status));
    out.push('"');

    out.push_str(",\"tool\":\"");
    out.push_str(&json_escape(tool));
    out.push('"');

    out.push_str(",\"version\":\"");
    out.push_str(&json_escape(env!("CARGO_PKG_VERSION")));
    out.push('"');

    out.push('}');
    out
}

impl Drop for Usage {
    fn drop(&mut self) {
        if self.log_path.is_none() {
            return;
        }

        let (status, kind, reason) = if self.end_set {
            ("failed", self.kind.clone(), self.reason.clone())
        } else if std::thread::panicking() {
            ("failed", Some("internal".to_string()), None)
        } else {
            ("completed", None, None)
        };

        self.write_record(status, kind.as_deref(), reason.as_deref());
    }
}
