// ABOUTME: Markdown wiki pages rendered from the community structure, byte-identical to code-review-graph's.
// ABOUTME: Port of wiki.py: md_cell, slugify and one page per community (overview, members, flows, dependencies).

use anyhow::{Context, Result};
use codegraph_graph::analysis::sanitize_name;
use codegraph_graph::graph_query::{CommunityRow, GraphQuery};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

const MEMBER_LIMIT: usize = 50;
const FLOW_LIMIT: usize = 10;
const DEPENDENCY_LIMIT: usize = 15;

/// One line of Markdown for a table cell or heading: sanitized, `&` and `|` escaped, line breaks
/// collapsed to a space, `-` when empty.
pub fn md_cell(value: &str) -> String {
    static LINE_BREAKS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\s*[\r\n]+\s*").expect("valid regex"));
    let text = sanitize_name(value)
        .replace('&', "&amp;")
        .replace('|', "&#124;");
    let text = LINE_BREAKS.replace_all(&text, " ");
    let text = text.trim();
    if text.is_empty() {
        "-".to_string()
    } else {
        text.to_string()
    }
}

/// Filename slug of a community name: NFKD, ASCII only, lowercase, runs of other characters
/// become `-`, at most 80 characters, `unnamed` when nothing is left.
pub fn slugify(name: &str) -> String {
    let ascii: String = name
        .nfkd()
        .filter(char::is_ascii)
        .collect::<String>()
        .to_lowercase();
    let mut slug = String::new();
    for c in ascii.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug: String = slug.chars().take(80).collect();
    if slug.is_empty() {
        "unnamed".to_string()
    } else {
        slug
    }
}

fn is_sqlite_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|e| e.downcast_ref::<rusqlite::Error>().is_some())
}

/// Top `limit` keys by count (descending), ties in first-seen order.
fn most_common(items: impl IntoIterator<Item = String>, limit: usize) -> Vec<(String, usize)> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in items {
        match counts.get_mut(&item) {
            Some(n) => *n += 1,
            None => {
                counts.insert(item.clone(), 1);
                order.push(item);
            }
        }
    }
    let mut ranked: Vec<(String, usize)> = order
        .into_iter()
        .map(|k| {
            let n = counts[&k];
            (k, n)
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(limit);
    ranked
}

async fn flow_lines(query: &GraphQuery, member_set: &HashSet<&str>) -> Result<Vec<String>> {
    let (flows, _) = query.list_flows("criticality", 200, None).await?;
    let mut through = Vec::new();
    for flow in flows {
        let names = query.flow_qualified_names(flow.id).await?;
        if names.iter().any(|n| member_set.contains(n.as_str())) {
            through.push(flow);
        }
    }
    let mut lines = Vec::new();
    if through.is_empty() {
        lines.push("No execution flows pass through this community.".to_string());
        return Ok(lines);
    }
    for flow in through.iter().take(FLOW_LIMIT) {
        lines.push(format!(
            "- **{}** (criticality: {:.2}, depth: {})",
            sanitize_name(&flow.name),
            flow.criticality,
            flow.depth
        ));
    }
    if through.len() > FLOW_LIMIT {
        lines.push(format!(
            "- *... and {} more flows.*",
            through.len() - FLOW_LIMIT
        ));
    }
    Ok(lines)
}

async fn dependency_lines(
    query: &GraphQuery,
    member_qns: &[String],
    member_set: &HashSet<&str>,
) -> Result<Vec<String>> {
    let mut outgoing = Vec::new();
    let mut incoming = Vec::new();
    if !member_qns.is_empty() {
        outgoing = query
            .outgoing_targets(member_qns)
            .await?
            .into_iter()
            .filter(|t| !member_set.contains(t.as_str()))
            .collect();
        incoming = query
            .incoming_sources(member_qns)
            .await?
            .into_iter()
            .filter(|s| !member_set.contains(s.as_str()))
            .collect();
    }
    let mut lines = Vec::new();
    let has_any = !outgoing.is_empty() || !incoming.is_empty();
    for (title, items) in [("Outgoing", outgoing), ("Incoming", incoming)] {
        if items.is_empty() {
            continue;
        }
        lines.push(format!("### {title}"));
        lines.push(String::new());
        for (qn, count) in most_common(items, DEPENDENCY_LIMIT) {
            lines.push(format!("- `{}` ({count} edge(s))", sanitize_name(&qn)));
        }
        lines.push(String::new());
    }
    if !has_any {
        lines.push("No cross-community dependencies detected.".to_string());
        lines.push(String::new());
    }
    Ok(lines)
}

/// Markdown page of one community: overview, members (top 50), flows through it and its
/// cross-community dependencies.
pub async fn community_page(query: &GraphQuery, community: &CommunityRow) -> Result<String> {
    let mut lines: Vec<String> = vec![format!("# {}", md_cell(&community.name)), String::new()];
    lines.push("## Overview".into());
    lines.push(String::new());
    if !community.description.is_empty() {
        lines.push(community.description.clone());
        lines.push(String::new());
    }
    lines.push(format!("- **Size**: {} nodes", community.size));
    lines.push(format!("- **Cohesion**: {:.4}", community.cohesion));
    if !community.dominant_language.is_empty() {
        lines.push(format!(
            "- **Dominant Language**: {}",
            community.dominant_language
        ));
    }
    lines.push(String::new());

    let member_qns = &community.members;
    lines.push("## Members".into());
    lines.push(String::new());
    if member_qns.is_empty() {
        lines.push("No members found.".into());
    } else {
        lines.push("| Name | Kind | File | Lines |".into());
        lines.push("|------|------|------|-------|".into());
        let mut rows = 0;
        for node in query
            .community_members(community.id)
            .await?
            .iter()
            .take(MEMBER_LIMIT)
        {
            if node.kind == "File" {
                continue;
            }
            let span = |v: Option<i64>| v.map_or_else(|| "None".to_string(), |n| n.to_string());
            lines.push(format!(
                "| {} | {} | {} | {} |",
                md_cell(&node.name),
                md_cell(&node.kind),
                md_cell(&node.file_path),
                md_cell(&format!(
                    "{}-{}",
                    span(node.line_start),
                    span(node.line_end)
                ))
            ));
            rows += 1;
        }
        if rows == 0 {
            lines.truncate(lines.len() - 2);
            lines.push("No non-file members found.".into());
        }
        if member_qns.len() > MEMBER_LIMIT {
            lines.push(String::new());
            lines.push(format!(
                "*... and {} more members.*",
                member_qns.len() - MEMBER_LIMIT
            ));
        }
    }
    lines.push(String::new());

    let member_set: HashSet<&str> = member_qns.iter().map(String::as_str).collect();
    lines.push("## Execution Flows".into());
    lines.push(String::new());
    match flow_lines(query, &member_set).await {
        Ok(found) => lines.extend(found),
        Err(e) if is_sqlite_error(&e) => lines.push("Execution flow data not available.".into()),
        Err(e) => return Err(e),
    }
    lines.push(String::new());

    lines.push("## Dependencies".into());
    lines.push(String::new());
    match dependency_lines(query, member_qns, &member_set).await {
        Ok(found) => lines.extend(found),
        Err(e) if is_sqlite_error(&e) => {
            lines.push("Dependency data not available.".into());
            lines.push(String::new());
        }
        Err(e) => return Err(e),
    }
    Ok(lines.join("\n"))
}

/// What `generate_wiki` did to the wiki directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WikiReport {
    pub pages_generated: usize,
    pub pages_updated: usize,
    pub pages_unchanged: usize,
}

/// Writes `content` unless the file already holds it (and `force` is off); returns whether the
/// file existed before, or `None` when it was left alone.
fn write_page(path: &Path, content: &str, force: bool) -> Result<Option<bool>> {
    let existed = path.exists();
    if existed && !force {
        let current = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if String::from_utf8_lossy(&current) == content {
            return Ok(None);
        }
    }
    std::fs::write(path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(Some(existed))
}

/// Port of `generate_wiki`: one page per community plus `index.md`, rewriting only pages whose
/// content changed unless `force`. Colliding slugs get `-2`, `-3`, ... in community order.
pub async fn generate_wiki(query: &GraphQuery, wiki_dir: &Path, force: bool) -> Result<WikiReport> {
    std::fs::create_dir_all(wiki_dir)
        .with_context(|| format!("creating {}", wiki_dir.display()))?;
    let communities = query.list_communities("size", 0).await?;
    let mut report = WikiReport {
        pages_generated: 0,
        pages_updated: 0,
        pages_unchanged: 0,
    };
    let mut entries: Vec<(String, String, i64)> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    for community in &communities {
        let base = slugify(&community.name);
        let mut slug = base.clone();
        let mut suffix = 2;
        while used.contains(&slug) {
            slug = format!("{base}-{suffix}");
            suffix += 1;
        }
        used.insert(slug.clone());
        let content = community_page(query, community).await?;
        match write_page(&wiki_dir.join(format!("{slug}.md")), &content, force)? {
            None => report.pages_unchanged += 1,
            Some(true) => report.pages_updated += 1,
            Some(false) => report.pages_generated += 1,
        }
        entries.push((slug, community.name.clone(), community.size));
    }

    let mut index: Vec<String> = vec![
        "# Code Wiki".into(),
        String::new(),
        "Auto-generated documentation from the code knowledge graph community structure.".into(),
        String::new(),
        format!("**Total communities**: {}", communities.len()),
        String::new(),
        "## Communities".into(),
        String::new(),
        "| Community | Size | Link |".into(),
        "|-----------|------|------|".into(),
    ];
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    for (slug, name, size) in &entries {
        index.push(format!(
            "| {} | {size} | [{slug}.md]({slug}.md) |",
            md_cell(name)
        ));
    }
    index.push(String::new());
    let index = index.join("\n");
    let index_path = wiki_dir.join("index.md");
    // CRG counts a forced index rewrite as generated, whether or not the file existed.
    if force {
        std::fs::write(&index_path, &index)
            .with_context(|| format!("writing {}", index_path.display()))?;
        report.pages_generated += 1;
    } else {
        match write_page(&index_path, &index, false)? {
            None => report.pages_unchanged += 1,
            Some(true) => report.pages_updated += 1,
            Some(false) => report.pages_generated += 1,
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_cell_escapes_pipes_and_newlines() {
        assert_eq!(md_cell("a|b\n c"), "a&#124;b c");
        assert_eq!(md_cell("x&y"), "x&amp;y");
        assert_eq!(md_cell("  "), "-");
    }

    #[test]
    fn slugify_cases() {
        assert_eq!(slugify("Data Processing"), "data-processing");
        // The em dash has no ASCII decomposition, so CRG drops it without a separator.
        assert_eq!(slugify("Ünïcode—name"), "unicodename");
        assert_eq!(slugify("Café au lait"), "cafe-au-lait");
        assert_eq!(slugify("!!!"), "unnamed");
        assert_eq!(slugify(&"a".repeat(100)).len(), 80);
    }

    #[test]
    fn most_common_keeps_first_seen_order_on_ties() {
        let items = ["b", "a", "c", "a"].map(String::from);
        let top = most_common(items, 2);
        assert_eq!(top, vec![("a".to_string(), 2), ("b".to_string(), 1)]);
    }
}
