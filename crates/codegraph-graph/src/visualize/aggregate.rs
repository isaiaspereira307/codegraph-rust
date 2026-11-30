// ABOUTME: Community and file aggregation of a visualize payload, plus the `auto` mode choice.
// ABOUTME: Ports _aggregate_community, _aggregate_file and _resolve_auto_mode of code-review-graph.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

/// A map that keeps first-insertion order, like a Python `dict` or `Counter`:
/// overwriting a key keeps its original position.
struct Ordered<K, V> {
    index: HashMap<K, usize>,
    entries: Vec<(K, V)>,
}

impl<K: Hash + Eq + Clone, V> Ordered<K, V> {
    fn new() -> Self {
        Self {
            index: HashMap::new(),
            entries: Vec::new(),
        }
    }

    /// The value for `key`, inserting `default()` at the end when it is new.
    fn entry(&mut self, key: K, default: impl FnOnce() -> V) -> &mut V {
        let slot = match self.index.get(&key) {
            Some(&slot) => slot,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, default()));
                self.entries.len() - 1
            }
        };
        &mut self.entries[slot].1
    }

    /// `dict[key] = value`.
    fn insert(&mut self, key: K, value: V) {
        match self.index.get(&key) {
            Some(&slot) => self.entries[slot].1 = value,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }
}

/// How the page draws the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    Auto,
    Full,
    Community,
    File,
}

fn items<'a>(data: &'a Value, key: &str) -> &'a [Value] {
    data.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn non_null<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

/// True if the payload carries any community assignment.
pub fn has_community_data(data: &Value) -> bool {
    if !items(data, "communities").is_empty() {
        return true;
    }
    items(data, "nodes")
        .iter()
        .any(|n| non_null(n, "community_id").is_some())
}

/// `auto` resolves to `Full` while both counts fit, else `Community` (or `File` without communities).
pub fn resolve_auto_mode(
    nodes: usize,
    edges: usize,
    max_nodes: usize,
    max_edges: usize,
    has_communities: bool,
) -> RenderMode {
    if nodes <= max_nodes && edges <= max_edges {
        RenderMode::Full
    } else if has_communities {
        RenderMode::Community
    } else {
        RenderMode::File
    }
}

/// One super-node per community, cross-community edge counts and per-community details.
pub fn aggregate_community(data: &Value) -> Value {
    let communities = items(data, "communities");
    let nodes = items(data, "nodes");
    let edges = items(data, "edges");

    let mut qn_to_cid: HashMap<String, i64> = HashMap::new();
    for c in communities {
        let Some(cid) = c.get("id").and_then(Value::as_i64) else {
            continue;
        };
        for qn in items(c, "members") {
            if let Some(qn) = qn.as_str() {
                qn_to_cid.insert(qn.to_string(), cid);
            }
        }
    }
    for n in nodes {
        if let Some(cid) = non_null(n, "community_id").and_then(Value::as_i64) {
            qn_to_cid
                .entry(str_of(n, "qualified_name").to_string())
                .or_insert(cid);
        }
    }
    let mut uncategorized = 0usize;
    for n in nodes {
        let qn = str_of(n, "qualified_name");
        if !qn_to_cid.contains_key(qn) {
            qn_to_cid.insert(qn.to_string(), -1);
            uncategorized += 1;
        }
    }

    // (name, size, language, description) per community id, in listed order; a later
    // duplicate id replaces the values but keeps the first position, as a dict does.
    let mut info: Ordered<i64, (Value, usize, Value, Value)> = Ordered::new();
    for c in communities {
        let Some(cid) = c.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let size = c
            .get("size")
            .and_then(Value::as_u64)
            .map(|s| s as usize)
            .unwrap_or_else(|| items(c, "members").len());
        info.insert(
            cid,
            (
                c.get("name")
                    .cloned()
                    .unwrap_or_else(|| json!(format!("Community {cid}"))),
                size,
                c.get("dominant_language").cloned().unwrap_or(json!("")),
                c.get("description").cloned().unwrap_or(json!("")),
            ),
        );
    }
    if uncategorized > 0 {
        info.insert(
            -1,
            (
                json!("Uncategorized"),
                uncategorized,
                json!(""),
                json!("Nodes not assigned to any community"),
            ),
        );
    }

    let super_nodes: Vec<Value> = info
        .entries
        .iter()
        .filter(|(_, (_, size, _, _))| *size > 0)
        .map(|(cid, (name, size, lang, desc))| {
            json!({
                "qualified_name": format!("__community__{cid}"),
                "name": name,
                "kind": "Community",
                "file_path": "",
                "line_start": null,
                "line_end": null,
                "language": lang,
                "community_id": cid,
                "member_count": size,
                "description": desc,
                "id": cid,
            })
        })
        .collect();

    // A Counter: pairs in first-seen order.
    let mut cross: Ordered<(i64, i64), usize> = Ordered::new();
    for e in edges {
        let src = qn_to_cid.get(str_of(e, "source"));
        let tgt = qn_to_cid.get(str_of(e, "target"));
        if let (Some(&s), Some(&t)) = (src, tgt)
            && s != t
        {
            *cross.entry((s.min(t), s.max(t)), || 0) += 1;
        }
    }
    let super_edges: Vec<Value> = cross
        .entries
        .into_iter()
        .map(|((source, target), weight)| {
            json!({
                "source": format!("__community__{source}"),
                "target": format!("__community__{target}"),
                "kind": "CROSS_COMMUNITY",
                "weight": weight,
            })
        })
        .collect();

    let mut members: BTreeMap<i64, HashSet<&str>> = BTreeMap::new();
    for (qn, cid) in &qn_to_cid {
        members.entry(*cid).or_default().insert(qn.as_str());
    }
    let mut details = Map::new();
    for (cid, set) in &members {
        let d_nodes: Vec<&Value> = nodes
            .iter()
            .filter(|n| set.contains(str_of(n, "qualified_name")))
            .collect();
        let d_edges: Vec<&Value> = edges
            .iter()
            .filter(|e| set.contains(str_of(e, "source")) && set.contains(str_of(e, "target")))
            .collect();
        details.insert(cid.to_string(), json!({"nodes": d_nodes, "edges": d_edges}));
    }

    json!({
        "nodes": super_nodes,
        "edges": super_edges,
        "stats": data.get("stats").cloned().unwrap_or(Value::Null),
        "flows": items(data, "flows"),
        "communities": communities,
        "mode": "community",
        "community_details": details,
    })
}

/// One node per file (sized by symbol count) and aggregated cross-file dependency edges.
pub fn aggregate_file(data: &Value) -> Value {
    let nodes = items(data, "nodes");
    let edges = items(data, "edges");

    // A Counter: files in first-seen order.
    let mut counts: Ordered<String, usize> = Ordered::new();
    let mut qn_to_file: HashMap<&str, &str> = HashMap::new();
    let mut languages: HashMap<&str, &str> = HashMap::new();
    let mut file_community: HashMap<&str, &Value> = HashMap::new();
    for n in nodes {
        let fp = str_of(n, "file_path");
        if fp.is_empty() {
            continue;
        }
        qn_to_file.insert(str_of(n, "qualified_name"), fp);
        let slot = counts.entry(fp.to_string(), || 0);
        if str_of(n, "kind") != "File" {
            *slot += 1;
        }
        let lang = str_of(n, "language");
        if !lang.is_empty() {
            languages.insert(fp, lang);
        }
        if let Some(cid) = non_null(n, "community_id") {
            file_community.entry(fp).or_insert(cid);
        }
    }

    let file_nodes: Vec<Value> = counts
        .entries
        .iter()
        .map(|(fp, count)| {
            let normalized = fp.replace('\\', "/");
            let parts: Vec<&str> = normalized.split('/').collect();
            let short = parts[parts.len() - 1];
            let label = if parts.len() >= 2 && !parts[parts.len() - 2].is_empty() {
                format!("{}/{}", parts[parts.len() - 2], short)
            } else {
                short.to_string()
            };
            json!({
                "qualified_name": fp,
                "name": label,
                "kind": "File",
                "file_path": fp,
                "line_start": null,
                "line_end": null,
                "language": languages.get(fp.as_str()).copied().unwrap_or(""),
                "community_id": file_community.get(fp.as_str()).copied().cloned().unwrap_or(Value::Null),
                "symbol_count": count,
            })
        })
        .collect();

    let mut cross: Ordered<(&str, &str), usize> = Ordered::new();
    for e in edges {
        let src = qn_to_file.get(str_of(e, "source"));
        let tgt = qn_to_file.get(str_of(e, "target"));
        if let (Some(&s), Some(&t)) = (src, tgt)
            && s != t
        {
            *cross.entry((s, t), || 0) += 1;
        }
    }
    let file_edges: Vec<Value> = cross
        .entries
        .into_iter()
        .map(|((s, t), w)| json!({"source": s, "target": t, "kind": "DEPENDS_ON", "weight": w}))
        .collect();

    json!({
        "nodes": file_nodes,
        "edges": file_edges,
        "stats": data.get("stats").cloned().unwrap_or(Value::Null),
        "flows": items(data, "flows"),
        "communities": items(data, "communities"),
        "mode": "file",
    })
}
