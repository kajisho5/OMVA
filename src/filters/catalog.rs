//! The same declarations supply the public catalog, defaults and argument checks.

use super::{bad, effects, planes, time};
use crate::R;
use std::sync::OnceLock;

const TOKEN_BYTES: usize = 128;
// A text argument can contain a whole color lookup table.
const TEXT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group { Planes, Effects, Time }

#[derive(Debug)]
pub struct Spec {
    pub name: &'static str,
    pub description: &'static str,
    /// Number of synchronous input frames. Generators use zero.
    pub frames: usize,
    pub args: Vec<Arg>,
    group: Group,
}

impl Spec {
    pub(super) fn new(name: &'static str, description: &'static str, frames: usize, args: Vec<Arg>) -> Self {
        Self { name, description, frames, args, group: Group::Planes }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Arg {
    pub name: &'static str,
    pub kind: Kind,
    pub unit: &'static str,
}

/// Numeric bounds are inclusive. Choice names are separated by a vertical bar.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Integer { min: i64, max: i64, default: i64 },
    Real { min: f64, max: f64, default: f64 },
    Choice { options: &'static str, default: &'static str },
    Text { format: &'static str, default: &'static str },
}

impl Arg {
    pub(super) fn int(name: &'static str, min: i64, max: i64, default: i64, unit: &'static str) -> Self {
        Self { name, kind: Kind::Integer { min, max, default }, unit }
    }

    pub(super) fn real(name: &'static str, min: f64, max: f64, default: f64, unit: &'static str) -> Self {
        Self { name, kind: Kind::Real { min, max, default }, unit }
    }

    pub(super) fn choice(name: &'static str, options: &'static str, default: &'static str) -> Self {
        Self { name, kind: Kind::Choice { options, default }, unit: "" }
    }

    pub(super) fn text(name: &'static str, format: &'static str, default: &'static str, unit: &'static str) -> Self {
        Self { name, kind: Kind::Text { format, default }, unit }
    }

    fn initial(self) -> String {
        match self.kind {
            Kind::Integer { default, .. } => default.to_string(),
            Kind::Real { default, .. } => format!("{default:?}"),
            Kind::Choice { default, .. } | Kind::Text { default, .. } => default.to_owned(),
        }
    }

    fn check(self, filter: &str, value: &str) -> R<()> {
        let limit = if matches!(self.kind, Kind::Text { .. }) { TEXT_BYTES } else { TOKEN_BYTES };
        if value.len() > limit {
            return Err(bad(&format!("{filter}.{} has {} bytes, maximum {limit}", self.name, value.len())));
        }
        match self.kind {
            Kind::Integer { min, max, default } => {
                let parsed = value.parse::<i64>();
                if !matches!(parsed, Ok(n) if (min..=max).contains(&n)) {
                    let candidate = parsed.unwrap_or(default).clamp(min, max);
                    return Err(bad(&format!(
                        "{filter}.{} = {value:?} requires an integer in {min}..={max} {}. Try {}={candidate}",
                        self.name, self.unit, self.name)));
                }
            }
            Kind::Real { min, max, default } => {
                let parsed = value.parse::<f64>().ok().filter(|n| n.is_finite());
                if !matches!(parsed, Some(n) if (min..=max).contains(&n)) {
                    let candidate = parsed.unwrap_or(default).clamp(min, max);
                    return Err(bad(&format!(
                        "{filter}.{} = {value:?} requires a finite number in {min:?}..={max:?} {}. Try {}={candidate:?}",
                        self.name, self.unit, self.name)));
                }
            }
            Kind::Choice { options, .. } => {
                if !options.split('|').any(|option| option == value) {
                    let hint = suggestion(value, options.split('|'));
                    return Err(bad(&format!("{filter}.{} = {value:?} must be one of {options}.{hint}", self.name)));
                }
            }
            // Each group checks its own text syntax and constraints between arguments.
            Kind::Text { .. } => {}
        }
        Ok(())
    }

    fn json(self) -> String {
        let (kind, range, default) = match self.kind {
            Kind::Integer { min, max, .. } => ("integer", format!("[{min},{max}]"), self.initial()),
            Kind::Real { min, max, .. } => ("real", format!("[{min:?},{max:?}]"), self.initial()),
            Kind::Choice { options, default } => {
                let choices = options.split('|').map(quote).collect::<Vec<_>>().join(",");
                ("choice", format!("[{choices}]"), quote(default))
            }
            Kind::Text { format, default } => ("text", quote(format), quote(default)),
        };
        format!(r#"{{"name":{},"type":"{kind}","range":{range},"default":{default},"unit":{}}}"#,
            quote(self.name), quote(self.unit))
    }
}

/// All video filters in name order.
pub fn catalog() -> &'static [Spec] {
    static SPECS: OnceLock<Vec<Spec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut specs = Vec::new();
        for (group, register) in [
            (Group::Planes, planes::register as fn(&mut Vec<Spec>)),
            (Group::Effects, effects::register),
            (Group::Time, time::register),
        ] {
            let start = specs.len();
            register(&mut specs);
            for spec in &mut specs[start..] { spec.group = group; }
        }
        specs.sort_by_key(|spec| spec.name);
        specs
    })
}

fn quote(text: &str) -> String {
    format!(r#""{}""#, crate::json_escape(text))
}

/// JSON array with a numeric pair, list of choices or text syntax for each range.
pub fn catalog_json() -> String {
    let entries = catalog().iter().map(|spec| {
        let args = spec.args.iter().map(|arg| arg.json()).collect::<Vec<_>>().join(",");
        format!(r#"{{"name":{},"description":{},"frames":{},"args":[{args}]}}"#,
            quote(spec.name), quote(spec.description), spec.frames)
    }).collect::<Vec<_>>();
    format!("[{}]", entries.join(","))
}

// Filter and argument identifiers are ASCII. Bound the work for misspelled
// names before computing edit distances, including for untrusted input.
fn suggestion<'a>(input: &str, names: impl Iterator<Item = &'a str>) -> String {
    let closest = names.min_by_key(|name| {
        let mut row: [usize; TOKEN_BYTES + 1] = std::array::from_fn(|i| i);
        for (i, a) in name.bytes().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, b) in input.bytes().enumerate() {
                let above = row[j + 1];
                row[j + 1] = (diagonal + usize::from(a != b)).min(1 + row[j].min(above));
                diagonal = above;
            }
        }
        row[input.len()]
    });
    closest.map_or_else(String::new, |name| format!(" Did you mean {name:?}?"))
}

fn check_name(what: &str, name: &str) -> R<()> {
    if name.is_empty() {
        return Err(bad(&format!("empty {what} name")));
    }
    if name.len() > TOKEN_BYTES {
        return Err(bad(&format!("{what} name has {} bytes, maximum {TOKEN_BYTES}", name.len())));
    }
    Ok(())
}

/// A validated filter invocation, including the defaults for omitted arguments.
#[derive(Clone, Debug)]
pub struct Config {
    pub(super) name: String,
    pub(super) frames: usize,
    pub(super) group: Group,
    values: Vec<(&'static str, String)>,
}

impl Config {
    /// Filter and argument names are case sensitive. Each argument may occur once.
    pub fn new(name: &str, args: &[(&str, &str)]) -> R<Self> {
        check_name("video filter", name)?;
        let spec = catalog().iter().find(|spec| spec.name == name).ok_or_else(|| {
            let hint = suggestion(name, catalog().iter().map(|spec| spec.name));
            bad(&format!("unknown video filter {name:?}.{hint}"))
        })?;
        let mut supplied = vec![None; spec.args.len()];
        for &(key, value) in args {
            check_name(&format!("{name} argument"), key)?;
            let index = spec.args.iter().position(|arg| arg.name == key).ok_or_else(|| {
                let hint = if spec.args.is_empty() {
                    format!(" {name} accepts no arguments.")
                } else {
                    suggestion(key, spec.args.iter().map(|arg| arg.name))
                };
                bad(&format!("unknown {name} argument {key:?}.{hint}"))
            })?;
            if supplied[index].replace(value).is_some() {
                return Err(bad(&format!("duplicate {name} argument {key:?}. Supply it only once")));
            }
        }
        let mut values = Vec::with_capacity(spec.args.len());
        for (&arg, value) in spec.args.iter().zip(supplied) {
            let initial;
            let value = match value {
                Some(v) => v,
                None => {
                    initial = arg.initial();
                    &initial
                }
            };
            arg.check(name, value)?;
            values.push((arg.name, value.to_owned()));
        }
        let config = Self { name: name.to_owned(), frames: spec.frames, group: spec.group, values };
        match spec.group {
            Group::Planes => planes::validate(&config)?,
            Group::Effects => effects::validate(&config)?,
            Group::Time => time::validate(&config)?,
        }
        Ok(config)
    }

    /// The same filter with another value, which has to be right. Nothing changes if it does
    /// not have the argument.
    pub(super) fn with(&self, key: &str, value: &str) -> std::borrow::Cow<'_, Config> {
        let mut config = std::borrow::Cow::Borrowed(self);
        if let Some(place) = self.values.iter().position(|(name, _)| *name == key) {
            config.to_mut().values[place].1 = value.to_string();
        }
        config
    }

    // Only the filter implementation chooses these keys and types.
    pub(super) fn s(&self, key: &str) -> &str {
        self.values.iter().find(|(name, _)| *name == key).expect("registered argument").1.as_str()
    }

    pub(super) fn f(&self, key: &str) -> f64 {
        self.s(key).parse().expect("validated number")
    }

    pub(super) fn signed(&self, key: &str) -> i64 {
        self.s(key).parse().expect("validated integer")
    }

    pub(super) fn i(&self, key: &str) -> usize {
        usize::try_from(self.signed(key)).expect("validated nonnegative index")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_and_consistent_defaults() {
        assert!(catalog().windows(2).all(|pair| pair[0].name < pair[1].name));
        for spec in catalog() {
            check_name("filter", spec.name).unwrap();
            assert!(!spec.description.is_empty());
            for (index, arg) in spec.args.iter().enumerate() {
                check_name("argument", arg.name).unwrap();
                assert!(!spec.args[..index].iter().any(|other| other.name == arg.name));
                if let Kind::Real { min, max, .. } = arg.kind {
                    assert!(min.is_finite() && max.is_finite());
                }
                arg.check(spec.name, &arg.initial()).unwrap();
            }
        }
    }

    #[test]
    fn suggestions_do_not_change_the_request() {
        let err = Config::new("zom", &[]).unwrap_err();
        assert!(err.message.contains("zoom"));
        let err = Config::new("zoom", &[("fator","2")]).unwrap_err();
        assert!(err.message.contains("factor"));
        let err = Config::new("stereo", &[("layout","top_botom")]).unwrap_err();
        assert!(err.message.ends_with(r#""top_bottom"?"#));
        assert!(Config::new("zoom", &[("factor","1"),("factor","1")]).is_err());
        assert!(Config::new("monochrome", &[("extra","1")]).is_err());
    }

    #[test]
    fn bounded_input_and_diagnostics() {
        for invalid in ["", &"a".repeat(TOKEN_BYTES + 1), &"界".repeat(10_000)] {
            assert!(Config::new(invalid, &[]).unwrap_err().message.len() < 256);
            assert!(Config::new("zoom", &[(invalid,"1")]).unwrap_err().message.len() < 256);
            assert!(Config::new("zoom", &[("factor",invalid)]).unwrap_err().message.len() < 256);
            assert!(Config::new("stereo", &[("layout",invalid)]).unwrap_err().message.len() < 256);
        }
        assert!(Config::new(&"z".repeat(TOKEN_BYTES), &[]).is_err());
    }

    #[test]
    fn ranges_and_suggested_values() {
        let err = Config::new("palette", &[("limit","257")]).unwrap_err();
        assert!(err.message.contains("1..=256"));
        assert!(err.message.contains("limit=256"));
        assert_eq!(Config::new("palette", &[("limit","256")]).unwrap().i("limit"), 256);
        assert_eq!(Config::new("palette", &[]).unwrap().i("limit"), 16);
        assert!(Config::new("palette", &[("limit","1.0")]).is_err());
        for invalid in ["NaN", "inf", "-inf", "1e999", "-1", "0", "2x"] {
            assert!(Config::new("zoom", &[("factor",invalid)]).is_err());
        }
        assert_eq!(Config::new("zoom", &[("factor","1e-6")]).unwrap().f("factor"), 1e-6);
    }

    #[test]
    fn json_preserves_types_and_escapes_text() {
        assert_eq!(Arg::int("n", 1, 5, 2, "frames").json(),
            r#"{"name":"n","type":"integer","range":[1,5],"default":2,"unit":"frames"}"#);
        assert_eq!(Arg::choice("axis", "x|y", "y").json(),
            r#"{"name":"axis","type":"choice","range":["x","y"],"default":"y","unit":""}"#);
        assert_eq!(Arg::text("t", "line", "a\n\"b\"", "").json(),
            r#"{"name":"t","type":"text","range":"line","default":"a\n\"b\"","unit":""}"#);
    }
}
