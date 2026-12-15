// ABOUTME: OpenCode registration for `codegraph init --agent opencode`: `mcp.servers.codegraph` in opencode.json(c).
// ABOUTME: Edits the file as text, so JSONC comments, trailing commas and key order survive install and uninstall.

use crate::agent_hooks;
use crate::uninstall::FileEdit;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Project config files OpenCode reads, in the order `init` picks an existing one.
pub(crate) const FILES: [&str; 2] = ["opencode.json", "opencode.jsonc"];

const ENTRY_TEXT: &str = r#"{ "type": "local", "command": ["codegraph", "start", "stdio"] }"#;

/// The entry `init` writes (OpenCode's `mcp.servers` schema: a local stdio command).
pub(crate) fn entry() -> Value {
    json!({"type": "local", "command": ["codegraph", "start", "stdio"]})
}

/// Replaces comments (and, with `commas`, trailing commas) by spaces, keeping byte offsets, so
/// spans found in the result apply to the original text.
fn blank(text: &str, commas: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut last: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                last = Some(i.min(bytes.len() - 1));
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                for byte in &mut out[start..i] {
                    if *byte != b'\n' && *byte != b'\r' {
                        *byte = b' ';
                    }
                }
            }
            b'}' | b']' => {
                if commas
                    && let Some(previous) = last
                    && bytes[previous] == b','
                {
                    out[previous] = b' ';
                }
                last = Some(i);
                i += 1;
            }
            byte if byte.is_ascii_whitespace() => i += 1,
            _ => {
                last = Some(i);
                i += 1;
            }
        }
    }
    // Every replaced byte (including each byte of a multi-byte character in a comment) became an
    // ASCII space, so the result is still valid UTF-8.
    String::from_utf8(out).expect("blanking keeps UTF-8 valid")
}

fn parse(original: &str) -> Result<Value> {
    let value: Value =
        serde_json::from_str(&blank(original, true)).context("Invalid JSON/JSONC")?;
    value.as_object().context("Must be a JSON object")?;
    Ok(value)
}

struct Member {
    key: String,
    start: usize,
    value: (usize, usize),
}

struct Object {
    open: usize,
    members: Vec<Member>,
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn string_end(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < bytes.len() && bytes[i] != b'"' {
        i += if bytes[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

fn value_end(bytes: &[u8], mut i: usize) -> usize {
    match bytes.get(i) {
        Some(b'"') => string_end(bytes, i),
        Some(b'{' | b'[') => {
            let mut depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        i = string_end(bytes, i);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return i + 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            i
        }
        _ => {
            while i < bytes.len() && !matches!(bytes[i], b',' | b'}' | b']') {
                i += 1;
            }
            // Trim trailing whitespace of a bare literal.
            while i > 0 && bytes[i - 1].is_ascii_whitespace() {
                i -= 1;
            }
            i
        }
    }
}

/// Members of the object whose `{` is at `open`, in a comment-blanked, already validated text.
fn object(text: &str, open: usize) -> Result<Object> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'{') {
        bail!("expected a JSON object");
    }
    let mut members = Vec::new();
    let mut i = open + 1;
    loop {
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(b'}') => break,
            Some(b',') => i += 1,
            Some(b'"') => {
                let key_end = string_end(bytes, i);
                let key: String = serde_json::from_str(&text[i..key_end])?;
                let colon = skip_ws(bytes, key_end);
                if bytes.get(colon) != Some(&b':') {
                    bail!("malformed JSON object");
                }
                let start = skip_ws(bytes, colon + 1);
                let end = value_end(bytes, start);
                members.push(Member {
                    key,
                    start: i,
                    value: (start, end),
                });
                i = end;
            }
            _ => bail!("malformed JSON object"),
        }
    }
    Ok(Object { open, members })
}

fn root(text: &str) -> Result<Object> {
    object(text, skip_ws(text.as_bytes(), 0))
}

fn find<'a>(object: &'a Object, key: &str) -> Option<&'a Member> {
    object.members.iter().find(|member| member.key == key)
}

/// True when the file already names a `codegraph` server, in the current `mcp.servers` form or
/// the deprecated `mcp.<name>` form. Either way it is left alone.
fn has_codegraph(value: &Value) -> bool {
    value.pointer("/mcp/servers/codegraph").is_some() || value.pointer("/mcp/codegraph").is_some()
}

/// Adds `mcp.servers.codegraph` as the first member of the innermost existing object, keeping
/// every other byte of the file. An existing `codegraph` server (anyone's) is left alone.
pub(crate) fn merge(original: &str) -> Result<String> {
    if original.trim().is_empty() {
        let mut text =
            serde_json::to_string_pretty(&json!({"mcp": {"servers": {"codegraph": entry()}}}))?;
        text.push('\n');
        return Ok(text);
    }
    let value = parse(original)?;
    if has_codegraph(&value) {
        return Ok(original.to_string());
    }
    for (pointer, name) in [("/mcp", "mcp"), ("/mcp/servers", "mcp.servers")] {
        if value.pointer(pointer).is_some_and(|v| !v.is_object()) {
            bail!("{name} must be a JSON object");
        }
    }
    let text = blank(original, false);
    let root = root(&text)?;
    let (target, depth, insert) = match find(&root, "mcp") {
        None => (
            root,
            1,
            format!(r#""mcp": {{ "servers": {{ "codegraph": {ENTRY_TEXT} }} }}"#),
        ),
        Some(mcp) => {
            let mcp = object(&text, mcp.value.0)?;
            match find(&mcp, "servers") {
                None => (
                    mcp,
                    2,
                    format!(r#""servers": {{ "codegraph": {ENTRY_TEXT} }}"#),
                ),
                Some(servers) => (
                    object(&text, servers.value.0)?,
                    3,
                    format!(r#""codegraph": {ENTRY_TEXT}"#),
                ),
            }
        }
    };
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let separator = if target.members.is_empty() { "" } else { "," };
    let at = target.open + 1;
    let merged = format!(
        "{}{newline}{}{insert}{separator}{}",
        &original[..at],
        "  ".repeat(depth),
        &original[at..]
    );
    if parse(&merged)?.pointer("/mcp/servers/codegraph") != Some(&entry()) {
        bail!("could not add mcp.servers.codegraph");
    }
    Ok(merged)
}

/// Removes `mcp.servers.codegraph` only when it equals the entry `init` writes, together with
/// `servers`/`mcp` when that leaves them empty. Inverse of [`merge`] byte for byte.
pub(crate) fn strip(original: &str) -> Result<String> {
    if original.trim().is_empty() {
        return Ok(original.to_string());
    }
    if parse(original)?.pointer("/mcp/servers/codegraph") != Some(&entry()) {
        return Ok(original.to_string());
    }
    let text = blank(original, false);
    let root = root(&text)?;
    let mcp = object(&text, find(&root, "mcp").context("mcp")?.value.0)?;
    let servers = object(&text, find(&mcp, "servers").context("servers")?.value.0)?;
    let (owner, key) = if servers.members.len() > 1 {
        (&servers, "codegraph")
    } else if mcp.members.len() > 1 {
        (&mcp, "servers")
    } else {
        (&root, "mcp")
    };
    let index = owner
        .members
        .iter()
        .position(|member| member.key == key)
        .context("member")?;
    let (start, end) = removal_span(&text, owner, index);
    Ok(format!("{}{}", &original[..start], &original[end..]))
}

fn removal_span(text: &str, owner: &Object, index: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let member = &owner.members[index];
    let after = skip_ws(bytes, member.value.1);
    let comma_after = bytes.get(after) == Some(&b',');
    if index > 0 && index + 1 == owner.members.len() {
        // Last of several: drop the comma that separated it from the previous member.
        let start = skip_ws(bytes, owner.members[index - 1].value.1);
        let end = if comma_after {
            after + 1
        } else {
            member.value.1
        };
        return (start, end);
    }
    let end = if comma_after {
        after + 1
    } else {
        member.value.1
    };
    // Take the indentation and the line break before the key when the key starts its line.
    let mut start = member.start;
    while start > 0 && matches!(bytes[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    if start > 0 && bytes[start - 1] == b'\n' {
        start -= 1;
        if start > 0 && bytes[start - 1] == b'\r' {
            start -= 1;
        }
    } else {
        start = member.start;
    }
    (start, end)
}

fn read(path: &Path) -> Result<Option<String>> {
    agent_hooks::reject_symlink(path)?;
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Cannot read {}", path.display())),
    }
}

/// The project file that registers a `codegraph` server for OpenCode, if any.
pub(crate) fn configured(project: &Path) -> Result<Option<PathBuf>> {
    for name in FILES {
        let path = project.join(name);
        if let Some(text) = read(&path)?
            && !text.trim().is_empty()
            && has_codegraph(&parse(&text).with_context(|| format!("In {}", path.display()))?)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Adds the entry to the first existing opencode.json/opencode.jsonc, or creates opencode.json.
pub(crate) fn plan_install(project: &Path) -> Result<Vec<(PathBuf, FileEdit)>> {
    if configured(project)?.is_some() {
        return Ok(Vec::new());
    }
    let mut path = project.join(FILES[0]);
    let mut original = String::new();
    for name in FILES {
        let candidate = project.join(name);
        if let Some(text) = read(&candidate)? {
            path = candidate;
            original = text;
            break;
        }
    }
    let merged = merge(&original).with_context(|| format!("Cannot update {}", path.display()))?;
    Ok(if merged == original {
        Vec::new()
    } else {
        vec![(path, FileEdit::Write(merged.into_bytes()))]
    })
}

/// Removes CodeGraph's entry from both files; a file left as `{}` (no comments) is deleted.
pub(crate) fn plan_uninstall(project: &Path) -> Result<Vec<(PathBuf, FileEdit)>> {
    let mut plan = Vec::new();
    for name in FILES {
        let path = project.join(name);
        let Some(original) = read(&path)? else {
            continue;
        };
        let stripped =
            strip(&original).with_context(|| format!("Cannot update {}", path.display()))?;
        if stripped == original {
            continue;
        }
        let compact: String = stripped.split_whitespace().collect();
        plan.push((
            path,
            if compact == "{}" {
                FileEdit::Delete
            } else {
                FileEdit::Write(stripped.into_bytes())
            },
        ));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSONC: &str = "{\n  // team model\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"model\": \"x/y\", /* inline */\n  \"mcp\": {\n    \"servers\": {\n      \"other\": { \"type\": \"local\", \"command\": [\"o\"], },\n    },\n  },\n}\n";

    #[test]
    fn merge_writes_the_current_mcp_servers_schema_and_strip_restores_bytes() {
        for original in [
            "{}",
            "{}\n",
            "{ \"model\": \"x/y\" }\n",
            "{\n  \"mcp\": {\n    \"timeout\": { \"startup\": 1000 }\n  }\n}\n",
            "{\r\n  \"mcp\": { \"servers\": { \"x\": { \"type\": \"local\", \"command\": [\"x\"] } } }\r\n}\r\n",
            JSONC,
        ] {
            let merged = merge(original).unwrap();
            let value = parse(&merged).unwrap();
            assert_eq!(value["mcp"]["servers"]["codegraph"], entry(), "{merged}");
            assert_eq!(value["mcp"]["servers"]["codegraph"]["type"], "local");
            assert_eq!(merge(&merged).unwrap(), merged);
            assert_eq!(strip(&merged).unwrap(), original, "{merged}");
        }
    }

    #[test]
    fn jsonc_comments_trailing_commas_and_other_servers_survive() {
        let merged = merge(JSONC).unwrap();
        for kept in [
            "// team model",
            "/* inline */",
            "\"model\": \"x/y\"",
            "\"other\": { \"type\": \"local\", \"command\": [\"o\"], },",
        ] {
            assert!(merged.contains(kept), "{kept} missing from {merged}");
        }
        let value = parse(&merged).unwrap();
        assert_eq!(value["mcp"]["servers"]["other"]["command"][0], "o");
    }

    #[test]
    fn empty_file_gets_a_fresh_config_that_strips_to_an_empty_object() {
        let fresh = merge("").unwrap();
        assert_eq!(
            parse(&fresh).unwrap()["mcp"]["servers"]["codegraph"],
            entry()
        );
        let stripped = strip(&fresh).unwrap();
        assert_eq!(stripped.split_whitespace().collect::<String>(), "{}");
    }

    #[test]
    fn users_own_codegraph_entries_are_never_touched() {
        for own in [
            r#"{"mcp":{"servers":{"codegraph":{"type":"local","command":["/opt/cg","start","stdio"]}}}}"#,
            r#"{"mcp":{"codegraph":{"type":"local","command":["codegraph"],"enabled":true}}}"#,
        ] {
            assert_eq!(merge(own).unwrap(), own);
            assert_eq!(strip(own).unwrap(), own);
        }
    }

    #[test]
    fn last_member_removal_keeps_the_previous_member_valid() {
        let user = "{\n  \"mcp\": {\n    \"servers\": {\n      \"a\": { \"type\": \"local\", \"command\": [\"a\"] },\n      \"codegraph\": { \"type\": \"local\", \"command\": [\"codegraph\", \"start\", \"stdio\"] }\n    }\n  }\n}\n";
        let stripped = strip(user).unwrap();
        let value = parse(&stripped).unwrap();
        assert!(value.pointer("/mcp/servers/codegraph").is_none());
        assert_eq!(value["mcp"]["servers"]["a"]["command"][0], "a");
        assert!(
            serde_json::from_str::<Value>(&stripped).is_ok(),
            "{stripped}"
        );
    }

    #[test]
    fn invalid_or_non_object_config_is_refused() {
        assert!(merge("{ not json").is_err());
        assert!(merge("[1]").is_err());
        assert!(merge(r#"{"mcp": []}"#).is_err());
        assert!(merge(r#"{"mcp": {"servers": 1}}"#).is_err());
    }

    #[test]
    fn blank_keeps_strings_that_look_like_comments() {
        let text = r#"{ "url": "https://x//y/*z*/", "a": [1, 2,], }"#;
        let value = parse(text).unwrap();
        assert_eq!(value["url"], "https://x//y/*z*/");
        assert_eq!(value["a"], json!([1, 2]));
    }
}
