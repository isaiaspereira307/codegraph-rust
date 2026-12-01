// ABOUTME: get_docs_section: one tagged section of the LLM-optimized reference, project copy first.
// ABOUTME: Port of tools/docs.py get_docs_section; the embedded reference documents codegraph itself.

use serde_json::{Value, json};
use std::path::Path;

const EMBEDDED_REFERENCE: &str = include_str!("docs_reference.md");

/// Sections of the embedded reference (CRG's list minus `embeddings`, removed by design).
pub const SECTIONS: [&str; 8] = [
    "usage",
    "review-delta",
    "review-pr",
    "commands",
    "legal",
    "watch",
    "languages",
    "troubleshooting",
];

/// Section `name` of `<project_root>/docs/LLM-OPTIMIZED-REFERENCE.md`, else of the embedded
/// reference. `{status: ok, section, content}` or `{status: not_found, error}`.
pub fn docs_section(project_root: &Path, name: &str) -> Value {
    let pattern = format!(
        r#"(?is)<section name="{}">(.*?)</section>"#,
        regex::escape(name)
    );
    let re = regex::Regex::new(&pattern).expect("escaped section name is a valid regex");
    let project = std::fs::read(project_root.join("docs/LLM-OPTIMIZED-REFERENCE.md"))
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    for text in project
        .iter()
        .map(String::as_str)
        .chain([EMBEDDED_REFERENCE])
    {
        if let Some(m) = re.captures(text) {
            return json!({
                "status": "ok",
                "section": name,
                "content": m[1].trim(),
            });
        }
    }
    json!({
        "status": "not_found",
        "error": format!("Section '{name}' not found. Available: {}", SECTIONS.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docs_section_reads_embedded() {
        let root = tempfile::tempdir().unwrap();
        for name in SECTIONS {
            let v = docs_section(root.path(), name);
            assert_eq!(v["status"], "ok", "{name}");
            assert!(!v["content"].as_str().unwrap().is_empty(), "{name}");
            assert!(!v["content"].as_str().unwrap().contains("<section"));
        }
        let v = docs_section(root.path(), "USAGE");
        assert_eq!(v["status"], "ok");
        assert_eq!(v["section"], "USAGE");
        assert!(
            v["content"]
                .as_str()
                .unwrap()
                .contains("get_minimal_context")
        );
    }

    #[test]
    fn docs_section_project_override_wins() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("docs")).unwrap();
        std::fs::write(
            root.path().join("docs/LLM-OPTIMIZED-REFERENCE.md"),
            "<section name=\"usage\">\n  custom usage \n</section>",
        )
        .unwrap();
        let v = docs_section(root.path(), "usage");
        assert_eq!(v["content"], "custom usage");
        // A section the project file lacks falls through to the embedded reference.
        let v = docs_section(root.path(), "legal");
        assert_eq!(v["status"], "ok");
        assert!(v["content"].as_str().unwrap().contains("MIT"));
    }

    #[test]
    fn docs_section_not_found_lists_available() {
        let root = tempfile::tempdir().unwrap();
        let v = docs_section(root.path(), "embeddings");
        assert_eq!(v["status"], "not_found");
        assert_eq!(
            v["error"],
            "Section 'embeddings' not found. Available: usage, review-delta, review-pr, \
             commands, legal, watch, languages, troubleshooting"
        );
    }

    #[test]
    fn embedded_reference_stays_small() {
        assert!(EMBEDDED_REFERENCE.len() < 13 * 1024);
    }
}
