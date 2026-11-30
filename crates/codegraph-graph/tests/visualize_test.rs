// ABOUTME: Checks the visualize payload against golden files written by code-review-graph.
// ABOUTME: Both sides read tests/fixtures/visualize/graph.db; regenerate with crg_golden.py.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_graph::visualize::{NeighbourhoodSpec, export_graph_data};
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

#[tokio::test]
async fn full_payload_is_deterministically_ordered() {
    let q = open_fixture();
    let got = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    let nodes = got["nodes"].as_array().unwrap();
    let node_keys: Vec<_> = nodes
        .iter()
        .map(|n| {
            (
                n["file_path"].as_str().unwrap().to_string(),
                n["line_start"].as_i64().unwrap(),
                n["qualified_name"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let mut sorted = node_keys.clone();
    sorted.sort();
    assert_eq!(node_keys, sorted);
    let edge_ids: Vec<_> = got["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_i64().unwrap())
        .collect();
    let mut sorted_ids = edge_ids.clone();
    sorted_ids.sort();
    assert_eq!(edge_ids, sorted_ids);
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
