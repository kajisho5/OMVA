//! The same declarations supply the public catalog, defaults and argument checks.

use super::{bad, effects, sound, stretch, resample, checks};
use crate::R;
use std::sync::OnceLock;

const TOKEN_BYTES: usize = 128;
// Long FIR responses are supplied as space-separated coefficients.
const TEXT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group { Sound, Effects, Stretch, Resample, Checks }

#[derive(Debug)]
pub struct Spec {
    pub name: &'static str,
    pub description: &'static str,
    /// Number of synchronized streams, including the primary input.
    pub inputs: usize,
    pub args: Vec<Arg>,
    group: Group,
}

impl Spec {
    pub(super) fn new(name: &'static str, description: &'static str, inputs: usize, args: Vec<Arg>) -> Self {
        Self { name, description, inputs, args, group: Group::Sound }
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

/// All audio filters in name order.
pub fn catalog() -> &'static [Spec] {
    static SPECS: OnceLock<Vec<Spec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut specs = Vec::new();
        for (group, register) in [
            (Group::Sound, sound::register as fn(&mut Vec<Spec>)),
            (Group::Effects, effects::register),
            (Group::Stretch, stretch::register),
            (Group::Resample, resample::register),
            (Group::Checks, checks::register),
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
        format!(r#"{{"name":{},"description":{},"inputs":{},"args":[{args}]}}"#,
            quote(spec.name), quote(spec.description), spec.inputs)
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
    pub(super) inputs: usize,
    pub(super) group: Group,
    values: Vec<(&'static str, String)>,
}

impl Config {
    /// Filter and argument names are case sensitive. Each argument may occur once.
    pub fn new(name: &str, args: &[(&str, &str)]) -> R<Self> {
        check_name("audio filter", name)?;
        let spec = catalog().iter().find(|spec| spec.name == name).ok_or_else(|| {
            let hint = suggestion(name, catalog().iter().map(|spec| spec.name));
            bad(&format!("unknown audio filter {name:?}.{hint}"))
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
        let config = Self { name: name.to_owned(), inputs: spec.inputs, group: spec.group, values };
        match spec.group {
            Group::Sound => sound::validate(&config)?,
            Group::Effects => effects::validate(&config)?,
            Group::Stretch => stretch::validate(&config)?,
            Group::Resample => resample::validate(&config)?,
            Group::Checks => checks::validate(&config)?,
        }
        Ok(config)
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
