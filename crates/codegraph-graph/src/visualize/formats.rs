// ABOUTME: The `codegraph visualize --format` exports: JSON, GraphML, Neo4j Cypher and an Obsidian vault.
// ABOUTME: Port of code-review-graph's exports.py (export_json .. export_obsidian_vault), byte for byte.

use super::{NeighbourhoodSpec, VisualizeError, export_graph_data};
use crate::analysis::sanitize_name;
use crate::graph_query::GraphQuery;
use anyhow::Context;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

const GRAPHML_NS: &str = "http://graphml.graphdrawing.org/xmlns";
const GRAPHML_SCHEMA: &str = "http://graphml.graphdrawing.org/xmlns/1.0/graphml.xsd";
/// Longest Obsidian slug, in characters.
const SLUG_MAX_CHARS: usize = 100;
/// Members listed on a community page.
const COMMUNITY_PAGE_MEMBERS: usize = 50;

async fn full_payload(query: &GraphQuery) -> Result<Value, VisualizeError> {
    export_graph_data(query, &NeighbourhoodSpec::default()).await
}

fn items<'a>(data: &'a Value, key: &str) -> &'a [Value] {
    data[key].as_array().map_or(&[], Vec::as_slice)
}

/// Python's `str(value)` for a JSON value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// `d.get(key, default)`: the default only when the key is absent.
fn get_str(map: &Value, key: &str, default: &str) -> String {
    map.get(key).map_or_else(|| default.to_string(), py_str)
}

/// `d.get(key, "") or ""`: null and empty both read as "".
fn get_or_empty(map: &Value, key: &str) -> String {
    match map.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(v) => py_str(v),
    }
}

fn write_file(path: &Path, text: &str) -> Result<(), VisualizeError> {
    std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Port of `export_json`: the whole-graph payload as indented UTF-8 JSON plus a newline,
/// written atomically (temporary file in the same directory, fsync, rename).
pub async fn export_json(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError> {
    let data = full_payload(q).await?;
    let dir = parent_dir(out);
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut text = serde_json::to_string_pretty(&data).context("cannot encode the payload")?;
    text.push('\n');
    let name = out
        .file_name()
        .map_or_else(|| "graph.json".into(), |n| n.to_string_lossy().into_owned());
    let (tmp, mut file) = create_temp(dir, &name)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            std::fs::rename(&tmp, out)
        });
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!("cannot write {}: {err}", out.display()).into());
    }
    tracing::info!("JSON exported to {}", out.display());
    Ok(out.to_path_buf())
}

/// A new `.<name>.<n>.tmp` file in `dir`, never one that already exists.
fn create_temp(dir: &Path, name: &str) -> Result<(PathBuf, std::fs::File), VisualizeError> {
    let pid = std::process::id();
    for attempt in 0u32.. {
        let path = dir.join(format!(".{name}.{pid}-{attempt}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 1000 => {}
            Err(err) => {
                return Err(anyhow::anyhow!("cannot create {}: {err}", path.display()).into());
            }
        }
    }
    unreachable!("the loop returns")
}

/// Port of `_xml_text`: drops the controls XML 1.0 cannot hold, then escapes `&`, `<`, `>`.
fn xml_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' => {}
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Port of `export_graphml`: GraphML 1.0 with synthetic `n<i>`/`e<i>` ids; the qualified
/// name travels in a `<data>` element. Edges with an undeclared endpoint are dropped.
pub async fn export_graphml(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError> {
    let data = full_payload(q).await?;
    let nodes = items(&data, "nodes");
    let edges = items(&data, "edges");
    let mut lines: Vec<String> = vec![
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.into(),
        format!(r#"<graphml xmlns="{GRAPHML_NS}""#),
        r#"  xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#.into(),
        format!(r#"  xsi:schemaLocation="{GRAPHML_NS} {GRAPHML_SCHEMA}">"#),
    ];
    for (id, domain, name, ty) in [
        ("qualified_name", "node", "qualified_name", "string"),
        ("name", "node", "name", "string"),
        ("kind", "node", "kind", "string"),
        ("file", "node", "file", "string"),
        ("language", "node", "language", "string"),
        ("community", "node", "community", "int"),
        ("edge_kind", "edge", "kind", "string"),
    ] {
        lines.push(format!(
            r#"  <key id="{id}" for="{domain}" attr.name="{name}" attr.type="{ty}"/>"#
        ));
    }
    lines.push(r#"  <graph id="code-review-graph" edgedefault="directed">"#.into());

    let mut node_ids: HashMap<String, String> = HashMap::new();
    for (index, n) in nodes.iter().enumerate() {
        node_ids
            .entry(py_str(&n["qualified_name"]))
            .or_insert_with(|| format!("n{index}"));
    }
    for (index, n) in nodes.iter().enumerate() {
        lines.push(format!(r#"    <node id="n{index}">"#));
        for (key, value) in [
            ("qualified_name", py_str(&n["qualified_name"])),
            ("name", get_str(n, "name", "")),
            ("kind", get_str(n, "kind", "")),
            ("file", get_str(n, "file_path", "")),
            ("language", get_or_empty(n, "language")),
        ] {
            lines.push(format!(
                r#"      <data key="{key}">{}</data>"#,
                xml_text(&value)
            ));
        }
        if let Some(cid) = n.get("community_id").and_then(py_int) {
            lines.push(format!(r#"      <data key="community">{cid}</data>"#));
        }
        lines.push("    </node>".into());
    }

    let mut written_edges = 0usize;
    for e in edges {
        let src = node_ids.get(&py_str(&e["source"]));
        let tgt = node_ids.get(&py_str(&e["target"]));
        let (Some(src), Some(tgt)) = (src, tgt) else {
            tracing::debug!(
                "GraphML: dropping edge with an unknown endpoint ({} -> {})",
                e["source"],
                e["target"]
            );
            continue;
        };
        lines.push(format!(
            r#"    <edge id="e{written_edges}" source="{src}" target="{tgt}">"#
        ));
        lines.push(format!(
            r#"      <data key="edge_kind">{}</data>"#,
            xml_text(&get_str(e, "kind", ""))
        ));
        lines.push("    </edge>".into());
        written_edges += 1;
    }
    lines.push("  </graph>".into());
    lines.push("</graphml>".into());

    write_file(out, &lines.join("\n"))?;
    tracing::info!(
        "GraphML exported to {} ({} nodes, {written_edges} edges)",
        out.display(),
        nodes.len()
    );
    Ok(out.to_path_buf())
}

/// Python's `int(value)` for a non-null number.
fn py_int(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|f| f.trunc() as i64))
}

/// Port of `_cypher_escape`: backslashes doubled, then single quotes escaped.
fn cypher_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Port of `_cypher_props`: strings quoted, booleans as Cypher literals, numbers as is;
/// anything else (null) is left out.
fn cypher_props(props: &[(&str, Value)]) -> String {
    let parts: Vec<String> = props
        .iter()
        .filter_map(|(k, v)| match v {
            Value::String(s) => Some(format!("{k}: '{}'", cypher_escape(s))),
            Value::Bool(b) => Some(format!("{k}: {b}")),
            Value::Number(n) => Some(format!("{k}: {n}")),
            _ => None,
        })
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// Port of `export_neo4j_cypher`: one `CREATE` per node, then one `MATCH .. CREATE` per edge,
/// in payload order.
pub async fn export_cypher(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError> {
    let data = full_payload(q).await?;
    let nodes = items(&data, "nodes");
    let edges = items(&data, "edges");
    let mut lines: Vec<String> = vec![
        "// Generated by code-review-graph".into(),
        "// Import: paste into Neo4j Browser or run via cypher-shell".into(),
        String::new(),
    ];
    for n in nodes {
        let kind = get_str(n, "kind", "Node");
        let mut props = vec![
            ("qualified_name", n["qualified_name"].clone()),
            ("name", n.get("name").cloned().unwrap_or_else(|| "".into())),
            (
                "file_path",
                n.get("file_path").cloned().unwrap_or_else(|| "".into()),
            ),
            ("language", Value::String(get_or_empty(n, "language"))),
        ];
        if let Some(cid) = n.get("community_id").filter(|c| !c.is_null()) {
            props.push(("community_id", cid.clone()));
        }
        lines.push(format!("CREATE (:{kind} {});", cypher_props(&props)));
    }
    lines.push(String::new());
    for e in edges {
        let kind = get_str(e, "kind", "RELATES_TO");
        lines.push(format!(
            "MATCH (a {{qualified_name: '{}'}}), (b {{qualified_name: '{}'}}) CREATE (a)-[:{kind}]->(b);",
            cypher_escape(&py_str(&e["source"])),
            cypher_escape(&py_str(&e["target"]))
        ));
    }
    write_file(out, &lines.join("\n"))?;
    tracing::info!(
        "Neo4j Cypher exported to {} ({} nodes, {} edges)",
        out.display(),
        nodes.len(),
        edges.len()
    );
    Ok(out.to_path_buf())
}

/// Port of `_yaml_scalar`: numbers and booleans bare, everything else as a JSON string
/// (a subset of YAML's double-quoted style).
pub fn yaml_scalar(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        other => serde_json::to_string(&py_str(other)).unwrap_or_default(),
    }
}

/// Python's `\w` on a `str` pattern: alphanumerics and the underscore.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Python's `\s` on a `str` pattern (`str.isspace`, which also counts U+001C..U+001F).
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Port of `_obsidian_slug`: lowercase, drop everything but word characters, whitespace and
/// `-`, fold whitespace and `_` runs into `-`, trim `-`, cut to 100 characters.
pub fn obsidian_slug(name: &str) -> String {
    let kept: String = name
        .to_lowercase()
        .chars()
        .filter(|&c| is_word(c) || is_space(c) || c == '-')
        .collect();
    let mut folded = String::with_capacity(kept.len());
    let mut in_run = false;
    for c in kept.chars() {
        if is_space(c) || c == '_' {
            if !in_run {
                folded.push('-');
            }
            in_run = true;
        } else {
            folded.push(c);
            in_run = false;
        }
    }
    let slug: String = folded
        .trim_matches('-')
        .chars()
        .take(SLUG_MAX_CHARS)
        .collect();
    if slug.is_empty() {
        "unnamed".into()
    } else {
        slug
    }
}

/// Port of `_obsidian_slugs`: a unique slug per qualified name; a repeated base gets
/// `-1`, `-2`, ... in node order.
fn obsidian_slugs(nodes: &[Value]) -> HashMap<String, String> {
    let mut slugs = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    for n in nodes {
        let qn = py_str(&n["qualified_name"]);
        let base = obsidian_slug(&n.get("name").map_or_else(|| qn.clone(), py_str));
        let mut slug = base.clone();
        let mut counter = next_suffix.get(&base).copied().unwrap_or(1);
        while taken.contains(&slug) {
            slug = format!("{base}-{counter}");
            counter += 1;
        }
        next_suffix.insert(base, counter);
        taken.insert(slug.clone());
        slugs.insert(qn, slug);
    }
    slugs
}

/// Python's `str.title()`: a cased character after an uncased one is uppercased, any
/// other cased character lowercased.
fn py_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cased = false;
    for c in s.chars() {
        if prev_cased {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        prev_cased = c.is_lowercase() || c.is_uppercase();
    }
    out
}

/// Port of `export_obsidian_vault`: one page per node (YAML frontmatter and wikilinks to
/// its neighbours), one `_COMMUNITY_<id>.md` per community and `_INDEX.md`. Like the CRG it
/// only writes its own pages: nothing in `out_dir` is deleted, so pages of nodes that no
/// longer exist stay until removed by hand.
pub async fn export_obsidian(q: &GraphQuery, out_dir: &Path) -> Result<PathBuf, VisualizeError> {
    let data = full_payload(q).await?;
    let nodes = items(&data, "nodes");
    let edges = items(&data, "edges");
    let communities = items(&data, "communities");
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("cannot create {}", out_dir.display()))?;

    let mut neighbors: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for e in edges {
        let (src, tgt) = (py_str(&e["source"]), py_str(&e["target"]));
        let kind = get_str(e, "kind", "RELATES_TO");
        neighbors
            .entry(src.clone())
            .or_default()
            .push((tgt.clone(), kind.clone()));
        neighbors.entry(tgt).or_default().push((src, kind));
    }
    let slugs = obsidian_slugs(nodes);

    for n in nodes {
        let qn = py_str(&n["qualified_name"]);
        let slug = &slugs[&qn];
        let name = n.get("name").map_or_else(|| qn.clone(), py_str);
        let kind = get_str(n, "kind", "");
        let file = get_str(n, "file_path", "");

        let mut lines = vec!["---".to_string()];
        lines.push(format!(
            "kind: {}",
            yaml_scalar(&Value::String(kind.clone()))
        ));
        lines.push(format!(
            "file: {}",
            yaml_scalar(&Value::String(file.clone()))
        ));
        lines.push(format!(
            "language: {}",
            yaml_scalar(&Value::String(get_or_empty(n, "language")))
        ));
        if let Some(cid) = n.get("community_id").filter(|c| !c.is_null()) {
            lines.push(format!("community: {}", yaml_scalar(cid)));
        }
        lines.push("tags:".into());
        lines.push(format!(
            "  - {}",
            yaml_scalar(&Value::String(kind.to_lowercase()))
        ));
        lines.push("---".into());
        lines.push(format!("# {}", sanitize_name(&name)));
        lines.push(String::new());
        lines.push(format!("**Kind:** {kind}"));
        lines.push(format!("**File:** `{file}`"));
        lines.push(String::new());

        if let Some(nbrs) = neighbors.get(&qn).filter(|v| !v.is_empty()) {
            lines.push("## Connections".into());
            lines.push(String::new());
            let mut seen: HashSet<&str> = HashSet::new();
            for (target, edge_kind) in nbrs {
                if let Some(tgt_slug) = slugs.get(target)
                    && seen.insert(tgt_slug.as_str())
                {
                    let tgt_name = py_title(&tgt_slug.replace('-', " "));
                    lines.push(format!("- {edge_kind}: [[{tgt_slug}|{tgt_name}]]"));
                }
            }
        }
        write_file(&out_dir.join(format!("{slug}.md")), &lines.join("\n"))?;
    }

    // Community id (as Python prints it) -> member qualified names, in node order.
    let mut community_map: HashMap<String, Vec<String>> = HashMap::new();
    for n in nodes {
        if let Some(cid) = n.get("community_id").filter(|c| !c.is_null()) {
            community_map
                .entry(py_str(cid))
                .or_default()
                .push(py_str(&n["qualified_name"]));
        }
    }
    for c in communities {
        let cid = c.get("id").map_or_else(|| "None".to_string(), py_str);
        let cname = c
            .get("name")
            .map_or_else(|| format!("community-{cid}"), py_str);
        let members = community_map.get(&cid).map_or(&[][..], Vec::as_slice);
        let size = c
            .get("size")
            .map_or_else(|| members.len().to_string(), py_str);
        let cohesion = c.get("cohesion").and_then(Value::as_f64).unwrap_or(0.0);
        let mut lines = vec![
            format!("# Community: {}", sanitize_name(&cname)),
            String::new(),
            format!("**Size:** {size}"),
            format!("**Cohesion:** {cohesion:.2}"),
        ];
        let lang = get_or_empty(c, "dominant_language");
        if !lang.is_empty() {
            lines.push(format!("**Language:** {lang}"));
        }
        lines.push(String::new());
        lines.push("## Members".into());
        lines.push(String::new());
        for qn in members.iter().take(COMMUNITY_PAGE_MEMBERS) {
            if let Some(slug) = slugs.get(qn) {
                lines.push(format!("- [[{slug}]]"));
            }
        }
        write_file(
            &out_dir.join(format!("_COMMUNITY_{cid}.md")),
            &lines.join("\n"),
        )?;
    }

    let mut index_lines = vec![
        "# Code Graph Index".to_string(),
        String::new(),
        format!("**Nodes:** {}", nodes.len()),
        format!("**Edges:** {}", edges.len()),
        format!("**Communities:** {}", communities.len()),
        String::new(),
        "## All Nodes".into(),
        String::new(),
    ];
    let mut by_name: Vec<&Value> = nodes.iter().collect();
    // Stable, like Python's sorted.
    by_name.sort_by_cached_key(|n| get_str(n, "name", ""));
    for n in by_name {
        if let Some(slug) = slugs.get(&py_str(&n["qualified_name"])) {
            index_lines.push(format!("- [[{slug}]] ({})", get_str(n, "kind", "")));
        }
    }
    write_file(&out_dir.join("_INDEX.md"), &index_lines.join("\n"))?;
    tracing::info!(
        "Obsidian vault exported to {} ({} pages)",
        out_dir.display(),
        nodes.len()
    );
    Ok(out_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn xml_text_drops_illegal_controls_and_keeps_del() {
        assert_eq!(
            xml_text("a\u{1}<b>&\n\t\u{7f}"),
            "a&lt;b&gt;&amp;\n\t\u{7f}"
        );
    }

    #[test]
    fn py_title_matches_python() {
        assert_eq!(py_title("foo bar"), "Foo Bar");
        assert_eq!(py_title("go 1"), "Go 1");
        assert_eq!(py_title("a2b"), "A2B");
        assert_eq!(py_title("tmpcgviz"), "Tmpcgviz");
    }

    #[test]
    fn cypher_props_skip_null_and_quote_strings() {
        let props = [
            ("a", json!("x'y")),
            ("b", Value::Null),
            ("c", json!(3)),
            ("d", json!(true)),
        ];
        assert_eq!(cypher_props(&props), r"{a: 'x\'y', c: 3, d: true}");
    }

    #[test]
    fn obsidian_slugs_suffix_collisions_in_order() {
        let nodes = [
            json!({"qualified_name": "a", "name": "go"}),
            json!({"qualified_name": "b", "name": "Go"}),
            json!({"qualified_name": "c", "name": "go-1"}),
        ];
        let slugs = obsidian_slugs(&nodes);
        assert_eq!(slugs["a"], "go");
        assert_eq!(slugs["b"], "go-1");
        assert_eq!(slugs["c"], "go-1-1");
    }
}
