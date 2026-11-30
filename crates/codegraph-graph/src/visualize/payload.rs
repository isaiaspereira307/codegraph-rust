// ABOUTME: Visualize payload {nodes, edges, stats, flows, communities} read from SQLite, cut to a neighbourhood when seeded.
// ABOUTME: Port of export_graph_data (no seed), node_to_dict, edge_to_dict, get_stats, get_flows, get_communities.

use super::names::{NameEntry, NameIndex, resolve_target};
use super::neighbourhood::extract;
use super::{NeighbourhoodSpec, VisualizeError};
use crate::analysis::sanitize_name;
use crate::graph_query::GraphQuery;
use anyhow::{Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// The CRG `visualize` payload. With an inactive `spec` it covers the whole graph;
/// with a seed it is the neighbourhood the spec describes (see `neighbourhood::extract`).
///
/// The spec is validated first, seeded or not, as the CRG does. Nodes come out in the
/// CRG's order (files sorted, each file's rows by id, first qualified name wins) and
/// edges by id. The order is part of the output: `aggregate_file` gives each file the
/// community of its first node. Edges whose source or target resolves to no node (or
/// to an empty name) are dropped, as in the CRG.
pub async fn export_graph_data(
    query: &GraphQuery,
    spec: &NeighbourhoodSpec,
) -> Result<Value, VisualizeError> {
    let spec = spec.validate()?;
    let payload = query
        .store()
        .with_conn(|conn| {
            // One snapshot for every read below.
            let tx = conn.transaction()?;
            full_payload(&tx)
        })
        .await?;
    if !spec.is_active() {
        return Ok(payload);
    }
    extract(payload, &spec)
}

fn full_payload(conn: &Connection) -> Result<Value> {
    let mut nodes: Vec<Value> = Vec::new();
    let mut seen_qn: HashSet<String> = HashSet::new();
    // Node order matters beyond the output: an ambiguous short name resolves to the
    // first candidate in this order (files sorted, then each file's rows by id).
    for file_path in all_files(conn)? {
        let mut stmt = conn.prepare_cached(
            "SELECT id, kind, name, qualified_name, file_path, line_start, line_end, language, \
             parent_name, params, return_type, is_test, extra, community_id \
             FROM nodes WHERE file_path = ?1 ORDER BY id",
        )?;
        let normalized = file_path.replace('\\', "/");
        let mut rows = stmt.query([normalized])?;
        while let Some(row) = rows.next()? {
            let qualified_name: String = row.get("qualified_name")?;
            if !seen_qn.insert(qualified_name) {
                continue;
            }
            nodes.push(node_payload(row)?);
        }
    }

    let index = NameIndex::build(nodes.iter().map(|n| NameEntry {
        qualified_name: n["qualified_name"].as_str().unwrap_or_default(),
        name: n["name"].as_str().unwrap_or_default(),
        kind: n["kind"].as_str().unwrap_or_default(),
        file_path: n["file_path"].as_str().unwrap_or_default(),
    }));

    let mut edges = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT id, kind, source_qualified, target_qualified, file_path, line, extra, \
         confidence, confidence_tier, target_resolution FROM edges ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let mut edge = edge_to_dict(row)?;
        let source = edge["source"].as_str().unwrap_or_default().to_string();
        let target = edge["target"].as_str().unwrap_or_default().to_string();
        let src = resolve_target(&source, &source, &seen_qn, &index);
        let tgt = resolve_target(&target, &source, &seen_qn, &index);
        // Python's `if src and tgt`: an empty name counts as unresolved.
        if let (Some(src), Some(tgt)) = (src, tgt)
            && !src.is_empty()
            && !tgt.is_empty()
        {
            edge["source"] = Value::String(src);
            edge["target"] = Value::String(tgt);
            edges.push(edge);
        }
    }

    Ok(json!({
        "nodes": nodes,
        "edges": edges,
        "stats": stats(conn)?,
        "flows": flows(conn)?,
        "communities": communities(conn)?,
    }))
}

/// `GraphStore.get_all_files`: every non-virtual node's file plus every edge's file.
fn all_files(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT file_path FROM nodes \
         WHERE extra IS NULL \
         OR json_valid(extra) = 0 \
         OR COALESCE(json_extract(extra, '$.virtual'), 0) != 1 \
         UNION \
         SELECT file_path FROM edges \
         ORDER BY file_path",
    )?;
    let files = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

/// A column as JSON, whatever its SQLite type.
fn column(row: &Row, name: &str) -> Result<Value> {
    Ok(match row.get_ref(name)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    })
}

fn text(row: &Row, name: &str) -> Result<Option<String>> {
    Ok(match column(row, name)? {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

/// `json.loads(extra)` when it is a non-empty object; anything else reads as `{}`.
///
/// `table` names the row's table for the warning logged when `extra` is not a JSON object.
fn extra_map(row: &Row, table: &str) -> Result<Map<String, Value>> {
    let raw = text(row, "extra")?.unwrap_or_default();
    if raw.is_empty() || raw == "{}" {
        return Ok(Map::new());
    }
    Ok(match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            let id = column(row, "id")?;
            tracing::warn!(%table, %id, "visualize: extra is not a JSON object; reading it as {{}}");
            Map::new()
        }
        Err(err) => {
            let id = column(row, "id")?;
            tracing::warn!(%table, %id, %err, "visualize: extra is not valid JSON; reading it as {{}}");
            Map::new()
        }
    })
}

/// Python truthiness of a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `isinstance(value, int) and not isinstance(value, bool)`.
fn is_int(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

/// Python `str(value)` for the JSON scalars a duplicate-key path can hold.
fn python_str(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(other) => other.to_string(),
    }
}

fn int_samples(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(20)
                .filter(|v| is_int(v))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// `node_to_dict` plus `params`, `return_type` and `community_id`.
fn node_payload(row: &Row) -> Result<Value> {
    let kind = text(row, "kind")?.unwrap_or_default();
    let language = text(row, "language")?.unwrap_or_default();
    let parent_name = match text(row, "parent_name")? {
        Some(p) if !p.is_empty() => Value::String(sanitize_name(&p)),
        Some(p) => Value::String(p),
        None => Value::Null,
    };
    let is_test = truthy(Some(&column(row, "is_test")?));
    let mut result = json!({
        "id": column(row, "id")?,
        "kind": kind,
        "name": sanitize_name(&text(row, "name")?.unwrap_or_default()),
        "qualified_name": sanitize_name(&text(row, "qualified_name")?.unwrap_or_default()),
        "file_path": column(row, "file_path")?,
        "line_start": column(row, "line_start")?,
        "line_end": column(row, "line_end")?,
        "language": language,
        "parent_name": parent_name,
        "is_test": is_test,
    });
    let extra = extra_map(row, "nodes")?;
    if kind == "YamlPath" || kind == "JsonPath" {
        let key = if kind == "JsonPath" { "json" } else { "yaml" };
        result[key] = Value::Object(path_metadata(&extra));
    } else if kind == "File" && language == "json" {
        let mut meta = Map::new();
        meta.insert(
            "truncated".into(),
            json!(truthy(extra.get("json_truncated"))),
        );
        meta.insert("values_indexed".into(), json!(false));
        if truthy(extra.get("json_locale_file")) {
            meta.insert("locale_file".into(), json!(true));
        }
        if truthy(extra.get("json_data_file")) {
            meta.insert("data_file".into(), json!(true));
        }
        result["json"] = Value::Object(meta);
    } else if kind == "File" && extra.contains_key("values_indexed") {
        result["yaml"] = Value::Object(file_yaml_metadata(&extra));
    }
    result["params"] = column(row, "params")?;
    result["return_type"] = column(row, "return_type")?;
    result["community_id"] = column(row, "community_id")?;
    Ok(result)
}

/// The `yaml`/`json` block of a YamlPath or JsonPath node.
fn path_metadata(extra: &Map<String, Value>) -> Map<String, Value> {
    let mut meta = Map::new();
    for key in ["schema_path", "example_path", "value_type"] {
        if let Some(Value::String(s)) = extra.get(key) {
            meta.insert(key.into(), json!(sanitize_name(s)));
        }
    }
    for key in [
        "document_index",
        "occurrence_count",
        "duplicate_key_occurrence_count",
        "duplicate_group_count",
    ] {
        if let Some(v) = extra.get(key).filter(|v| is_int(v)) {
            meta.insert(key.into(), v.clone());
        }
    }
    for key in [
        "duplicate_key",
        "duplicate_groups_truncated",
        "is_alias",
        "anchor_definition",
        "yaml_merge",
        "lines_truncated",
    ] {
        if let Some(v @ Value::Bool(_)) = extra.get(key) {
            meta.insert(key.into(), v.clone());
        }
    }
    if let Some(Value::Array(types)) = extra.get("value_types") {
        let types: Vec<Value> = types
            .iter()
            .take(20)
            .filter_map(Value::as_str)
            .map(|s| json!(sanitize_name(s)))
            .collect();
        meta.insert("value_types".into(), Value::Array(types));
    }
    if let Some(Value::Array(lines)) = extra.get("line_samples") {
        let samples = int_samples(extra.get("line_samples"));
        let kept = samples.len() as i64;
        meta.insert("line_samples".into(), Value::Array(samples));
        let occurrences = match extra.get("occurrence_count") {
            None => Some(lines.len() as i64),
            Some(v) if is_int(v) => v.as_i64(),
            Some(_) => None,
        };
        if let Some(count) = occurrences {
            meta.insert("line_samples_omitted".into(), json!((count - kept).max(0)));
        }
    }
    meta
}

/// The `yaml` block of a YAML File node.
fn file_yaml_metadata(extra: &Map<String, Value>) -> Map<String, Value> {
    let get_or_zero = |key: &str| extra.get(key).cloned().unwrap_or(json!(0));
    let mut meta = Map::new();
    meta.insert("document_count".into(), get_or_zero("yaml_document_count"));
    meta.insert(
        "duplicate_key_count".into(),
        get_or_zero("yaml_duplicate_key_count"),
    );
    meta.insert(
        "unsupported_key_count".into(),
        get_or_zero("yaml_unsupported_key_count"),
    );
    meta.insert(
        "truncated".into(),
        json!(truthy(extra.get("yaml_truncated"))),
    );
    meta.insert("values_indexed".into(), json!(false));
    if truthy(extra.get("yaml_locale_file")) {
        meta.insert("locale_file".into(), json!(true));
    }
    if let Some(Value::Array(items)) = extra.get("yaml_duplicate_keys") {
        let keys: Vec<Value> = items
            .iter()
            .take(100)
            .filter_map(Value::as_object)
            .map(|item| {
                json!({
                    "document_index": item.get("document_index").cloned().unwrap_or(Value::Null),
                    "path": sanitize_name(&python_str(item.get("path"))),
                    "occurrence_count": item.get("occurrence_count").cloned().unwrap_or(Value::Null),
                    "line_samples": int_samples(item.get("line_samples")),
                    "lines_truncated": truthy(item.get("lines_truncated")),
                })
            })
            .collect();
        meta.insert("duplicate_keys".into(), Value::Array(keys));
    }
    meta
}

/// `edge_to_dict`.
fn edge_to_dict(row: &Row) -> Result<Value> {
    let mut result = json!({
        "id": column(row, "id")?,
        "kind": column(row, "kind")?,
        "source": sanitize_name(&text(row, "source_qualified")?.unwrap_or_default()),
        "target": sanitize_name(&text(row, "target_qualified")?.unwrap_or_default()),
        "file_path": column(row, "file_path")?,
        "line": column(row, "line")?,
        "confidence": column(row, "confidence")?,
        "confidence_tier": column(row, "confidence_tier")?,
    });
    if text(row, "target_resolution")?.as_deref() == Some("unresolved") {
        result["target_resolution"] = json!("unresolved");
    }
    let extra = extra_map(row, "edges")?;
    for resolution in ["ambiguous", "unresolved"] {
        let key = format!("{resolution}_targets");
        let Some(Value::Array(targets)) = extra.get(&key) else {
            continue;
        };
        let kept: Vec<Value> = targets
            .iter()
            .take(20)
            .filter_map(Value::as_str)
            .map(|s| json!(sanitize_name(s)))
            .collect();
        let kept_len = kept.len() as i64;
        // Python's isinstance(count, int) also accepts a bool.
        let (count, count_num) = match extra.get(&format!("{resolution}_target_count")) {
            Some(v) if is_int(v) => (v.clone(), v.as_i64().unwrap_or(i64::MAX)),
            Some(Value::Bool(b)) => (json!(*b), *b as i64),
            _ => (json!(targets.len()), targets.len() as i64),
        };
        let truncated =
            truthy(extra.get(&format!("{resolution}_targets_truncated"))) || count_num > kept_len;
        result[key.as_str()] = Value::Array(kept);
        result[format!("{resolution}_target_count").as_str()] = count;
        result[format!("{resolution}_targets_truncated").as_str()] = json!(truncated);
    }
    Ok(result)
}

/// `GraphStore.get_stats` as a dict.
fn stats(conn: &Connection) -> Result<Value> {
    let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    let grouped = |sql: &str| -> Result<Map<String, Value>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut map = Map::new();
        for row in rows {
            let (kind, n) = row?;
            map.insert(kind, json!(n));
        }
        Ok(map)
    };
    let nodes_by_kind = grouped(
        "SELECT CASE WHEN extra LIKE '%\"verilog_kind\"%' THEN 'Signal' \
         ELSE kind END AS display_kind, COUNT(*) AS cnt FROM nodes \
         GROUP BY CASE WHEN extra LIKE '%\"verilog_kind\"%' THEN 'Signal' ELSE kind END",
    )?;
    let edges_by_kind = grouped("SELECT kind, COUNT(*) AS cnt FROM edges GROUP BY kind")?;
    let languages: Vec<String> = conn
        .prepare(
            "SELECT DISTINCT language FROM nodes WHERE kind = 'File' \
             AND language IS NOT NULL AND language != '' ORDER BY language",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let last_updated: Option<String> = conn
        .query_row(
            "SELECT value FROM metadata WHERE key = 'last_updated'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json!({
        "total_nodes": count("SELECT COUNT(*) FROM nodes")?,
        "total_edges": count("SELECT COUNT(*) FROM edges")?,
        "nodes_by_kind": nodes_by_kind,
        "edges_by_kind": edges_by_kind,
        "languages": languages,
        "files_count": count("SELECT COUNT(*) FROM nodes WHERE kind = 'File'")?,
        "last_updated": last_updated,
    }))
}

/// `flows.get_flows(store, limit=100)`.
fn flows(conn: &Connection) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT * FROM flows ORDER BY criticality DESC LIMIT 100")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let path_json = text(row, "path_json")?.unwrap_or_default();
        let path: Value = serde_json::from_str(&path_json)
            .with_context(|| format!("flow path_json is not JSON: {path_json:?}"))?;
        out.push(json!({
            "id": column(row, "id")?,
            "name": sanitize_name(&text(row, "name")?.unwrap_or_default()),
            "entry_point_id": column(row, "entry_point_id")?,
            "depth": column(row, "depth")?,
            "node_count": column(row, "node_count")?,
            "file_count": column(row, "file_count")?,
            "criticality": column(row, "criticality")?,
            "path": path,
            "created_at": column(row, "created_at")?,
            "updated_at": column(row, "updated_at")?,
        }));
    }
    Ok(out)
}

/// `communities.get_communities(store)`: every community, largest first, with its members.
fn communities(conn: &Connection) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT * FROM communities WHERE size >= 0 ORDER BY size DESC")?;
    let mut members_stmt =
        conn.prepare("SELECT qualified_name FROM nodes WHERE community_id = ?1")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id = column(row, "id")?;
        let members: Vec<String> = members_stmt
            .query_map([id.as_i64().unwrap_or_default()], |r| r.get::<_, String>(0))?
            .map(|qn| qn.map(|qn| sanitize_name(&qn)))
            .collect::<rusqlite::Result<_>>()?;
        out.push(json!({
            "id": id,
            "name": sanitize_name(&text(row, "name")?.unwrap_or_default()),
            "level": column(row, "level")?,
            "cohesion": column(row, "cohesion")?,
            "size": column(row, "size")?,
            "dominant_language": text(row, "dominant_language")?.unwrap_or_default(),
            "description": sanitize_name(&text(row, "description")?.unwrap_or_default()),
            "members": members,
        }));
    }
    Ok(out)
}
