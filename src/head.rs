//! What every result says about itself: which component wrote it, in which
//! version, and which version of the output format it has (error taxonomy
//! registry, §2.5). It is added in one place, so that no component can lack it.

use crate::{err_json, PErr};

/// The version of the output format. It is raised if a field is removed or
/// renamed or gets another meaning, and not if one is added.
pub const OUTPUT_VERSION: u32 = 1;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A report of `component` with its head. JSON begins with a brace and XML with
/// its declaration. Everything else is CSV, whose rows begin with a name. An
/// empty report says nothing and stays empty.
pub fn report(component: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    if let Some(members) = text.strip_prefix('{') {
        let head = format!("\"component\": \"{component}\", \"version\": \"{VERSION}\", \"output_version\": {OUTPUT_VERSION}");
        return format!("{{\n  \"omva\": {{ {head} }},{members}");
    }
    if text.starts_with("<?xml") {
        // The root element is the first one behind the declaration.
        let root = text.find("?>").and_then(|end| text[end..].find('<').map(|at| end + at + 1));
        let end = root.and_then(|root| text[root..].find([' ', '>', '/', '\n']).map(|length| root + length));
        let (front, back) = text.split_at(end.unwrap_or(text.len()));
        return format!("{front} component=\"{component}\" version=\"{VERSION}\" output_version=\"{OUTPUT_VERSION}\"{back}");
    }
    format!("omva,{component},{VERSION},{OUTPUT_VERSION}\n{text}")
}

/// An error of `component` as one line of JSON.
pub fn error(component: &str, error: &PErr) -> String {
    let text = err_json(error);
    let members = text.strip_suffix('}').unwrap_or(&text);
    format!("{members},\"omva\":{{\"component\":\"{component}\",\"version\":\"{VERSION}\",\"output_version\":{OUTPUT_VERSION}}}}}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_has_a_head_in_every_notation() {
        let json = report("cut", "{\n  \"a\": 1\n}\n");
        assert_eq!(json, format!("{{\n  \"omva\": {{ \"component\": \"cut\", \"version\": \"{VERSION}\", \"output_version\": 1 }},\n  \"a\": 1\n}}\n"));
        let head = format!(" component=\"cut\" version=\"{VERSION}\" output_version=\"1\"");
        let declared = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        for (root, rest) in [("<cut", ">\n</cut>\n"), ("<omva", "><frame /></omva>\n"), ("<cut", " a=\"1\"/>"), ("<cut", "/>")] {
            assert_eq!(report("cut", &format!("{declared}{root}{rest}")), format!("{declared}{root}{head}{rest}"));
        }
        assert_eq!(report("cut", "input,a\nverified,true\n"), format!("omva,cut,{VERSION},1\ninput,a\nverified,true\n"));
        assert_eq!(report("analyze", ""), "");
    }

    #[test]
    fn an_error_says_which_component_returned_it() {
        let plain = PErr::new("io_error", "io_error", "a: {b, c}");
        let head = format!("\"omva\":{{\"component\":\"cut\",\"version\":\"{VERSION}\",\"output_version\":1}}");
        assert_eq!(error("cut", &plain), format!("{{\"error\":{{\"code\":\"io_error\",\"category\":\"io_error\",\"message\":\"a: {{b, c}}\"}},{head}}}"));
        assert!(error("cut", &PErr { details: Some("{\"a\":1}".to_string()), ..plain }).ends_with(&format!(",\"details\":{{\"a\":1}}}},{head}}}")));
    }
}
