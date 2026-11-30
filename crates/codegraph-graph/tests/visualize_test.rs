// ABOUTME: Checks the visualize payload against golden files written by code-review-graph.
// ABOUTME: Both sides read tests/fixtures/visualize/graph.db; regenerate with crg_golden.py.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_graph::visualize::{
    NeighbourhoodSpec, RenderMode, aggregate_community, aggregate_file, export_graph_data,
    has_community_data, resolve_auto_mode,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::TempDir;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/visualize")
}

/// A copy of the fixture database in a temporary project, with `sql` applied first.
struct Fixture {
    _dir: TempDir,
    query: GraphQuery,
}

impl std::ops::Deref for Fixture {
    type Target = GraphQuery;
    fn deref(&self) -> &GraphQuery {
        &self.query
    }
}

fn open_fixture_with_sql(sql: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db_dir = dir.path().join(".code-review-graph");
    std::fs::create_dir_all(&db_dir).unwrap();
    std::fs::copy(fixture_dir().join("graph.db"), db_dir.join("graph.db")).unwrap();
    if !sql.is_empty() {
        let conn = rusqlite::Connection::open(db_dir.join("graph.db")).unwrap();
        conn.execute_batch(sql).unwrap();
    }
    let store = SqliteGraphStore::open(dir.path()).unwrap();
    Fixture {
        _dir: dir,
        query: GraphQuery::new(store),
    }
}

fn open_fixture() -> Fixture {
    open_fixture_with_sql("")
}

fn golden(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_dir().join("golden").join(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Numbers become f64 (Python writes 1.0 where Rust may write 1).
fn numbers_as_f64(value: Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.into_iter().map(numbers_as_f64).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, numbers_as_f64(v)))
                .collect(),
        ),
        other => other,
    }
}

fn sort_by_key(items: &mut [Value], key: impl Fn(&Value) -> String) {
    items.sort_by_key(|item| key(item));
}

/// Order-insensitive form of a payload: nodes by qualified name, edges by
/// (kind, source, target, line, id), community members alphabetically.
fn canonical(value: Value) -> Value {
    let mut value = numbers_as_f64(value);
    if let Some(nodes) = value.get_mut("nodes").and_then(Value::as_array_mut) {
        sort_by_key(nodes, |n| n["qualified_name"].to_string());
    }
    if let Some(edges) = value.get_mut("edges").and_then(Value::as_array_mut) {
        sort_by_key(edges, |e| {
            format!(
                "{}\u{0}{}\u{0}{}\u{0}{:020}\u{0}{:020}",
                e["kind"],
                e["source"],
                e["target"],
                e["line"].as_f64().unwrap_or(-1.0) as i64,
                e["id"].as_f64().unwrap_or(-1.0) as i64
            )
        });
    }
    if let Some(communities) = value.get_mut("communities").and_then(Value::as_array_mut) {
        for community in communities {
            if let Some(members) = community.get_mut("members").and_then(Value::as_array_mut) {
                sort_by_key(members, |m| m.to_string());
            }
        }
    }
    value
}

#[tokio::test]
async fn full_payload_matches_crg() {
    let q = open_fixture();
    let got = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    assert_eq!(canonical(got), canonical(golden("full.json")));
}

#[tokio::test]
async fn payload_without_postprocess_tables_rows() {
    let q = open_fixture_with_sql(
        "delete from flows; delete from flow_memberships; delete from communities; \
         update nodes set community_id = null;",
    );
    let got = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    assert_eq!(got["flows"], json!([]));
    assert_eq!(got["communities"], json!([]));
    assert!(
        got["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["community_id"].is_null())
    );
}

fn qualified_names(payload: &Value) -> Vec<String> {
    payload["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

fn edge_ends(payload: &Value) -> Vec<(String, String)> {
    payload["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["source"].to_string(), e["target"].to_string()))
        .collect()
}

#[tokio::test]
async fn full_payload_keeps_crg_order() {
    // Order is output, not presentation: `_aggregate_file` gives each file the
    // community of its first node, so nodes must come out exactly as the CRG lists them.
    let q = open_fixture();
    let got = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    let want = golden("full.json");
    assert_eq!(qualified_names(&got), qualified_names(&want));
    let ids = |p: &Value| -> Vec<i64> {
        p["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(ids(&got), ids(&want));
}

#[tokio::test]
async fn aggregates_keep_crg_order() {
    let q = open_fixture();
    let full = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    for (got, name) in [
        (aggregate_community(&full), "community.json"),
        (aggregate_file(&full), "file.json"),
    ] {
        let want = golden(name);
        assert_eq!(
            qualified_names(&got),
            qualified_names(&want),
            "{name} nodes"
        );
        assert_eq!(edge_ends(&got), edge_ends(&want), "{name} edges");
    }
}

#[tokio::test]
async fn payload_drops_edges_with_an_empty_end() {
    // A node whose qualified name is empty resolves to "", which the CRG treats as unresolved.
    let q = open_fixture_with_sql(
        "insert into nodes (kind, name, qualified_name, file_path, updated_at) \
         select 'Function', 'blank', '', file_path, 0 from nodes where kind = 'File' limit 1; \
         insert into edges (kind, source_qualified, target_qualified, file_path, updated_at) \
         select 'CALLS', qualified_name, '', file_path, 0 from nodes where kind = 'Function' \
         and qualified_name != '' limit 1;",
    );
    let got = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    for e in got["edges"].as_array().unwrap() {
        assert_ne!(e["source"], json!(""));
        assert_ne!(e["target"], json!(""));
    }
}

#[tokio::test]
async fn payload_reports_a_broken_metadata_table() {
    let q = open_fixture();
    let db = q._dir.path().join(".code-review-graph/graph.db");
    rusqlite::Connection::open(db)
        .unwrap()
        .execute_batch("drop table metadata;")
        .unwrap();
    assert!(
        export_graph_data(&q, &NeighbourhoodSpec::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn seeded_spec_is_not_implemented_yet() {
    let q = open_fixture();
    let spec = NeighbourhoodSpec {
        seed_symbols: vec!["main".into()],
        ..NeighbourhoodSpec::default()
    };
    assert!(spec.is_active());
    assert!(!NeighbourhoodSpec::default().is_active());
    assert!(export_graph_data(&q, &spec).await.is_err());
}

/// `canonical` plus the aggregate-only orderings: super-nodes by id, super-edges by
/// (source, target), and the inner lists of `community_details`.
fn canonical_aggregate(value: Value) -> Value {
    let mut value = canonical(value);
    if let Some(nodes) = value.get_mut("nodes").and_then(Value::as_array_mut) {
        sort_by_key(nodes, |n| {
            format!("{:020}", n["id"].as_f64().unwrap_or(0.0) as i64 + (1 << 40))
                + &n["qualified_name"].to_string()
        });
    }
    if let Some(edges) = value.get_mut("edges").and_then(Value::as_array_mut) {
        sort_by_key(edges, |e| format!("{}\0{}", e["source"], e["target"]));
    }
    if let Some(details) = value
        .get_mut("community_details")
        .and_then(Value::as_object_mut)
    {
        for detail in details.values_mut() {
            *detail = canonical(detail.take());
        }
    }
    value
}

#[tokio::test]
async fn community_aggregate_matches_crg() {
    let q = open_fixture();
    let full = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    let got = aggregate_community(&full);
    assert!(got["community_details"].get("-1").is_some());
    assert_eq!(
        canonical_aggregate(got),
        canonical_aggregate(golden("community.json"))
    );
}

#[tokio::test]
async fn file_aggregate_matches_crg() {
    // A file takes the community of its first node that has one, so this also
    // checks that the Rust payload lists nodes in the CRG's order.
    let q = open_fixture();
    let full = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    assert_eq!(
        canonical_aggregate(aggregate_file(&full)),
        canonical_aggregate(golden("file.json"))
    );
}

#[test]
fn auto_mode_thresholds() {
    assert_eq!(
        resolve_auto_mode(3000, 9000, 3000, 9000, true),
        RenderMode::Full
    );
    assert_eq!(
        resolve_auto_mode(3001, 10, 3000, 9000, true),
        RenderMode::Community
    );
    assert_eq!(
        resolve_auto_mode(10, 9001, 3000, 9000, false),
        RenderMode::File
    );
}

#[test]
fn aggregate_empty_graph() {
    let empty = json!({"nodes": [], "edges": [], "stats": {}, "flows": [], "communities": []});
    assert_eq!(aggregate_community(&empty)["nodes"], json!([]));
    assert_eq!(aggregate_file(&empty)["nodes"], json!([]));
    assert!(!has_community_data(&empty));
}
