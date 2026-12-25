//! The reports of the components, in JSON, XML and CSV.

use super::{Options, Written};
use crate::movie::Movie;
use crate::{csv_escape, json_escape, xml_escape};

/// A value in a report.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    /// A number or a truth value.
    Plain(String),
    /// `null` in JSON, left out in XML, empty in CSV.
    Nothing,
}

impl From<&str> for Value {
    fn from(text: &str) -> Value {
        Value::Text(text.to_string())
    }
}

impl From<usize> for Value {
    fn from(number: usize) -> Value {
        Value::Plain(number.to_string())
    }
}

impl From<u64> for Value {
    fn from(number: u64) -> Value {
        Value::Plain(number.to_string())
    }
}

impl From<bool> for Value {
    fn from(truth: bool) -> Value {
        Value::Plain(truth.to_string())
    }
}

/// A number of seconds.
impl From<f64> for Value {
    fn from(seconds: f64) -> Value {
        // Without the sign of a zero.
        Value::Plain(format!("{:.6}", seconds + 0.0))
    }
}

impl From<Option<f64>> for Value {
    fn from(seconds: Option<f64>) -> Value {
        seconds.map_or(Value::Nothing, Value::from)
    }
}

impl Value {
    fn json(&self) -> String {
        match self {
            Value::Text(text) => format!("\"{}\"", json_escape(text)),
            Value::Plain(value) => value.clone(),
            Value::Nothing => "null".to_string(),
        }
    }

    fn csv(&self) -> String {
        match self {
            Value::Text(text) => csv_escape(text),
            Value::Plain(value) => value.clone(),
            Value::Nothing => String::new(),
        }
    }
}

pub type Fields = Vec<(&'static str, Value)>;

/// What only one component reports.
pub struct Section {
    /// The name in JSON and CSV.
    pub name: &'static str,
    /// The name of the element in XML.
    pub element: &'static str,
    pub fields: Fields,
    /// Whether CSV has a row per field, instead of one for the section.
    pub row_per_field: bool,
}

pub struct Report {
    /// The name of the root element in XML.
    root: &'static str,
    /// Whether the component has several inputs.
    several: bool,
    inputs: Vec<Fields>,
    output: Fields,
    sections: Vec<Section>,
    streams: Vec<Fields>,
    not_carried_over: Vec<String>,
    checks: Vec<Fields>,
}

impl Report {
    /// The report on `written`, a file that has passed its verification.
    pub fn new(
        root: &'static str,
        options: &Options,
        inputs: &[Movie],
        sections: impl IntoIterator<Item = Section>,
        written: Written,
    ) -> Report {
        let input = |(path, movie): (&String, &Movie)| {
            let seconds = |ticks| movie.clock.seconds(ticks);
            vec![
                ("path", path.as_str().into()),
                ("format_name", "mov,mp4,m4a,3gp,3g2,mj2".into()),
                ("duration", seconds(super::length(movie, movie.clock)).into()),
                ("size", movie.len.into()),
                ("streams", movie.tracks.len().into()),
                ("start_time", seconds(movie.start).into()),
                ("unreferenced_media_bytes", movie.unreferenced_bytes().into()),
            ]
        };
        let stream = |(index, stream): (usize, &super::Stream)| {
            vec![
                ("index", index.into()),
                ("codec_name", stream.codec.as_str().into()),
                ("codec_type", stream.kind.into()),
                ("samples", stream.samples.into()),
                ("duration", stream.duration.into()),
            ]
        };
        let check = |check: &super::Check| {
            vec![
                ("name", check.name.as_str().into()),
                ("expected", check.expected.as_str().into()),
                ("actual", check.actual.as_str().into()),
                ("ok", check.ok.into()),
            ]
        };
        Report {
            root,
            several: options.several,
            inputs: options.inputs.iter().zip(inputs).map(input).collect(),
            output: vec![
                ("path", options.output.as_str().into()),
                ("size", written.size.into()),
                ("faststart", options.faststart.into()),
            ],
            sections: sections.into_iter().collect(),
            streams: written.streams.iter().enumerate().map(stream).collect(),
            checks: written.checks.iter().map(check).collect(),
            not_carried_over: written.not_carried_over,
        }
    }

    /// Add a field to each of the inputs.
    pub fn add_to_inputs(&mut self, name: &'static str, values: impl Iterator<Item = Value>) {
        self.inputs.iter_mut().zip(values).for_each(|(input, value)| input.push((name, value)));
    }

    /// Add a field to each of the streams.
    pub fn add_to_streams(&mut self, name: &'static str, values: impl Iterator<Item = Value>) {
        self.streams.iter_mut().zip(values).for_each(|(stream, value)| stream.push((name, value)));
    }

    pub fn json(&self) -> String {
        let object = |fields: &Fields| {
            let members: Vec<String> = fields.iter().map(|(name, value)| format!("\"{name}\": {}", value.json())).collect();
            format!("{{ {} }}", members.join(", "))
        };
        let array = |elements: Vec<String>| match elements.is_empty() {
            true => "[]".to_string(),
            false => format!("[\n    {}\n  ]", elements.join(",\n    ")),
        };
        let objects = |rows: &[Fields]| array(rows.iter().map(object).collect());
        let mut members = vec![match self.several {
            true => ("inputs", objects(&self.inputs)),
            false => ("input", self.inputs.first().map(object).unwrap_or_default()),
        }];
        members.push(("output", object(&self.output)));
        members.extend(self.sections.iter().map(|s| (s.name, object(&s.fields))));
        members.push(("streams", objects(&self.streams)));
        let paths = self.not_carried_over.iter().map(|path| Value::from(path.as_str()).json());
        members.push(("not_carried_over", array(paths.collect())));
        members.push(("verified", "true".to_string()));
        members.push(("checks", objects(&self.checks)));
        let members: Vec<String> = members.iter().map(|(name, value)| format!("  \"{name}\": {value}")).collect();
        format!("{{\n{}\n}}\n", members.join(",\n"))
    }

    pub fn xml(&self) -> String {
        let element = |name: &str, fields: &Fields| {
            let mut out = format!("<{name}");
            for (name, value) in fields {
                match value {
                    Value::Text(value) | Value::Plain(value) => {
                        out.push_str(&format!(" {name}=\"{}\"", xml_escape(value)));
                    }
                    Value::Nothing => {}
                }
            }
            out + "/>"
        };
        let mut lines: Vec<String> = self.inputs.iter().map(|input| element("input", input)).collect();
        lines.push(element("output", &self.output));
        lines.extend(self.sections.iter().map(|s| element(s.element, &s.fields)));
        lines.push("<streams>".to_string());
        lines.extend(self.streams.iter().map(|stream| "    ".to_string() + &element("stream", stream)));
        lines.push("</streams>".to_string());
        let path = |path: &String| element("not_carried_over", &vec![("path", path.as_str().into())]);
        lines.extend(self.not_carried_over.iter().map(path));
        lines.push("<checks>".to_string());
        lines.extend(self.checks.iter().map(|check| "    ".to_string() + &element("check", check)));
        lines.push("</checks>".to_string());
        let root = self.root;
        let lines = lines.join("\n    ");
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{root} verified=\"true\">\n    {lines}\n</{root}>\n")
    }

    pub fn csv(&self) -> String {
        let row = |name: &str, fields: &Fields| {
            let values: Vec<String> = fields.iter().map(|(_, value)| value.csv()).collect();
            format!("{name},{}\n", values.join(","))
        };
        let mut out: String = self.inputs.iter().map(|input| row("input", input)).collect();
        out += &row("output", &self.output);
        for section in &self.sections {
            if section.row_per_field {
                let field = |(name, value): &(&str, Value)| format!("{}.{name},{}\n", section.name, value.csv());
                out.extend(section.fields.iter().map(field));
            } else {
                out += &row(section.name, &section.fields);
            }
        }
        out.extend(self.streams.iter().map(|stream| row("stream", stream)));
        out.extend(self.not_carried_over.iter().map(|path| format!("not_carried_over,{}\n", csv_escape(path))));
        out.extend(self.checks.iter().map(|check| row("check", check)));
        out + "verified,true\n"
    }
}
