//! Rendering `{{KEY}}` placeholders.
//!
//! The XcodeGen project and the `Info.plist` come from the port's templates, with the values of one bundle put in: the
//! stage folder, the static library, the bundle id, the team, the deployment target. A placeholder left in the result
//! is an error: it would reach XcodeGen as a literal `{{…}}` and produce a project that cannot build.

use anyhow::{Result, bail};

/// Replaces every `{{KEY}}` in `text` with the matching value. Fails on a placeholder no value names.
pub fn render(text: &str, values: &[(&str, &str)]) -> Result<String> {
    let mut out = text.to_owned();
    for (key, value) in values {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    if let Some(at) = out.find("{{") {
        let end = out[at..].find("}}").map_or(out.len(), |e| at + e + 2);
        bail!("the template has a placeholder no value fills: {}", &out[at..end]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_every_placeholder() {
        let text = "name: {{APP}}\nid: {{BUNDLE}}\n";
        let out = render(text, &[("APP", "ProjectAvalanche"), ("BUNDLE", "org.example.tvos")]).unwrap();
        assert_eq!(out, "name: ProjectAvalanche\nid: org.example.tvos\n");
    }

    #[test]
    fn refuses_a_placeholder_nobody_fills() {
        let err = render("a {{MISSING}} b", &[("OTHER", "x")]).unwrap_err().to_string();
        assert!(err.contains("{{MISSING}}"), "{err}");
    }

    #[test]
    fn leaves_single_braces_alone() {
        assert_eq!(render("a {b} c", &[]).unwrap(), "a {b} c");
    }
}
