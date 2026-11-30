// ABOUTME: Checks the visualize payload against golden files written by code-review-graph.
// ABOUTME: Both sides read tests/fixtures/visualize/graph.db; regenerate with crg_golden.py.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_graph::visualize::{
    NeighbourhoodSpec, RenderMode, SeedReport, aggregate_community, aggregate_file, export_cypher,
    export_graph_data, export_graphml, export_json, export_obsidian, has_community_data,
    obsidian_slug, resolve_auto_mode, seed_report, yaml_scalar,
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

/// `export_graph_data(store, **kwargs)` arguments as a spec; `None` when a value
/// cannot be expressed in Rust (a negative count, which `usize` rules out).
fn spec_from_kwargs(kwargs: &Value) -> Option<NeighbourhoodSpec> {
    let strings = |key: &str| -> Vec<String> {
        kwargs[key]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
            .unwrap_or_default()
    };
    let string = |key: &str| kwargs[key].as_str().map(str::to_string);
    let count = |key: &str| -> Option<Option<usize>> {
        match kwargs.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(v) => usize::try_from(v.as_i64().unwrap()).ok().map(Some),
        }
    };
    let defaults = NeighbourhoodSpec::default();
    Some(NeighbourhoodSpec {
        seed_symbols: strings("seed_symbols"),
        seed_files: strings("seed_files"),
        seed_flow: string("seed_flow"),
        path_from: string("path_from"),
        path_to: string("path_to"),
        depth: count("depth")?.unwrap_or(defaults.depth),
        render_depth: count("render_depth")?,
        max_nodes: count("max_nodes")?.unwrap_or(defaults.max_nodes),
    })
}

async fn check_neighbourhood_case(case: &str) {
    let kwargs = golden("nb_cases.json")["views"][case].clone();
    let spec = spec_from_kwargs(&kwargs).unwrap();
    assert!(spec.is_active(), "{case}");
    let q = open_fixture();
    let got = export_graph_data(&q, &spec).await.unwrap();
    assert_eq!(
        canonical(got),
        canonical(golden(&format!("nb_{case}.json"))),
        "{case}"
    );
}

#[tokio::test]
async fn neighbourhood_symbol_d1_matches_crg() {
    check_neighbourhood_case("symbol_d1").await;
}

#[tokio::test]
async fn neighbourhood_symbol_d2_matches_crg() {
    check_neighbourhood_case("symbol_d2").await;
}

#[tokio::test]
async fn neighbourhood_file_glob_matches_crg() {
    check_neighbourhood_case("file_glob").await;
}

#[tokio::test]
async fn neighbourhood_flow_matches_crg() {
    check_neighbourhood_case("flow").await;
}

#[tokio::test]
async fn neighbourhood_path_matches_crg() {
    check_neighbourhood_case("path").await;
}

#[tokio::test]
async fn neighbourhood_path_undirected_matches_crg() {
    check_neighbourhood_case("path_undirected").await;
}

#[tokio::test]
async fn neighbourhood_path_none_matches_crg() {
    check_neighbourhood_case("path_none").await;
}

#[tokio::test]
async fn neighbourhood_budget_matches_crg() {
    check_neighbourhood_case("budget").await;
}

#[tokio::test]
async fn neighbourhood_budget_seeds_matches_crg() {
    check_neighbourhood_case("budget_seeds").await;
}

#[tokio::test]
async fn neighbourhood_bare_name_matches_crg() {
    check_neighbourhood_case("bare_name").await;
}

#[tokio::test]
async fn neighbourhood_mixed_matches_crg() {
    check_neighbourhood_case("mixed").await;
}

#[tokio::test]
async fn neighbourhood_errors_match_crg() {
    let q = open_fixture();
    let cases = golden("nb_cases.json")["errors"].clone();
    let messages = golden("nb_errors.json");
    let mut checked = 0;
    for (case, kwargs) in cases.as_object().unwrap() {
        let Some(spec) = spec_from_kwargs(kwargs) else {
            // depth=-1: `usize` cannot hold it, so the CLI's parser rejects it first.
            assert_eq!(case, "negative_depth");
            continue;
        };
        let err = export_graph_data(&q, &spec).await.expect_err(case);
        // The Rust port points at its own command for detecting flows; the golden keeps
        // the CRG wording, so substitute it here instead of editing the golden.
        let expected = messages[case].as_str().unwrap().replace(
            "run 'code-review-graph postprocess' to detect flows",
            "run 'codegraph build' to detect flows",
        );
        assert_eq!(err.to_string(), expected, "{case}");
        checked += 1;
    }
    assert_eq!(checked, cases.as_object().unwrap().len() - 1);
}

#[tokio::test]
async fn neighbourhood_validate_rejects_lone_path_end() {
    let spec = NeighbourhoodSpec {
        path_to: Some("x".into()),
        ..NeighbourhoodSpec::default()
    };
    assert!(spec.validate().is_err());
    assert!(NeighbourhoodSpec::default().validate().is_ok());
    assert!(!NeighbourhoodSpec::default().is_active());
}

#[tokio::test]
async fn neighbourhood_file_glob_is_fnmatch() {
    // fnmatch, not a shell glob: `*` crosses `/`, and `{a,b}` is literal text.
    let q = open_fixture();
    let spec = |pattern: &str| NeighbourhoodSpec {
        seed_files: vec![pattern.into()],
        ..NeighbourhoodSpec::default()
    };
    let crossing = export_graph_data(&q, &spec("/tmp/cgviz.SVKXpt/*/core.py"))
        .await
        .unwrap();
    assert!(
        crossing["neighbourhood"]["seeds_requested"]
            .as_u64()
            .unwrap()
            > 0
    );
    let braces = export_graph_data(&q, &spec("/tmp/cgviz.SVKXpt/python/app/{core,util}.py")).await;
    assert_eq!(
        braces.unwrap_err().to_string(),
        "no indexed file matches: /tmp/cgviz.SVKXpt/python/app/{core,util}.py"
    );
}

#[tokio::test]
async fn seed_report_from_budget_case() {
    let report = seed_report(&golden("nb_budget_seeds.json"));
    let want = golden("nb_budget_seeds.json");
    let block = &want["neighbourhood"];
    assert_eq!(
        report,
        SeedReport {
            seeds: block["seeds"].as_array().unwrap().len(),
            seeds_requested: 33,
            seeds_dropped: 28,
            truncated: true,
            max_nodes: 5,
            node_count: 5,
        }
    );
    let q = open_fixture();
    let spec = spec_from_kwargs(&golden("nb_cases.json")["views"]["budget"]).unwrap();
    let got = export_graph_data(&q, &spec).await.unwrap();
    let report = seed_report(&got);
    assert_eq!(
        (report.seeds, report.seeds_dropped, report.truncated),
        (1, 0, true)
    );
    assert_eq!((report.max_nodes, report.node_count), (5, 5));
    // An unseeded payload has no block: the CRG falls back to zeros and the default cap.
    let full = export_graph_data(&q, &NeighbourhoodSpec::default())
        .await
        .unwrap();
    let report = seed_report(&full);
    assert_eq!(report.seeds, 0);
    assert_eq!(report.max_nodes, 1500);
    assert_eq!(report.node_count, full["nodes"].as_array().unwrap().len());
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

// --- `--format` exports (exports.py). Node and edge order comes from the database in both
// the CRG and the port, so GraphML, Cypher and Obsidian are compared byte for byte.

fn golden_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture_dir().join("golden").join(name)).unwrap()
}

/// Same text, with a readable diff of the first differing line on failure.
fn assert_same_text(got: &[u8], want: &[u8], what: &str) {
    if got == want {
        return;
    }
    let (got, want) = (String::from_utf8_lossy(got), String::from_utf8_lossy(want));
    let line = got
        .lines()
        .zip(want.lines())
        .position(|(g, w)| g != w)
        .unwrap_or_else(|| got.lines().count().min(want.lines().count()));
    panic!(
        "{what} differs at line {}:\n got: {:?}\nwant: {:?}\n(got {} bytes, want {} bytes)",
        line + 1,
        got.lines().nth(line),
        want.lines().nth(line),
        got.len(),
        want.len()
    );
}

#[tokio::test]
async fn export_json_matches_crg() {
    let q = open_fixture();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("nested/graph.json");
    let written = export_json(&q, &out).await.unwrap();
    assert_eq!(written, out);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.ends_with("}\n"), "json.dump plus a newline");
    let got: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(canonical(got), canonical(golden("export.json")));
    // The temporary file of the atomic write is gone.
    let names: Vec<_> = std::fs::read_dir(out.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("graph.json")]);
}

#[tokio::test]
async fn export_graphml_matches_crg() {
    let q = open_fixture();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("graph.graphml");
    assert_eq!(export_graphml(&q, &out).await.unwrap(), out);
    assert_same_text(
        &std::fs::read(&out).unwrap(),
        &golden_bytes("export.graphml"),
        "graph.graphml",
    );
}

#[tokio::test]
async fn export_cypher_matches_crg() {
    let q = open_fixture();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("graph.cypher");
    assert_eq!(export_cypher(&q, &out).await.unwrap(), out);
    assert_same_text(
        &std::fs::read(&out).unwrap(),
        &golden_bytes("export.cypher"),
        "graph.cypher",
    );
}

#[tokio::test]
async fn cypher_escapes_quotes_and_backslash() {
    // The first node and the edges it starts become `a'b\c`.
    let q = open_fixture_with_sql(
        r"update edges set source_qualified = 'a''b\c'
              where source_qualified = (select qualified_name from nodes
                                        where id = (select min(id) from nodes));
          update nodes set qualified_name = 'a''b\c', name = 'a''b\c'
              where id = (select min(id) from nodes);",
    );
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("graph.cypher");
    export_cypher(&q, &out).await.unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    // _cypher_escape: backslash doubled first, then the quote escaped.
    assert!(
        text.contains(r"{qualified_name: 'a\'b\\c', name: 'a\'b\\c', "),
        "{text}"
    );
    assert!(
        text.contains(r"MATCH (a {qualified_name: 'a\'b\\c'}), "),
        "{text}"
    );
}

/// Every file of a directory, by name.
fn dir_files(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn export_obsidian_matches_crg() {
    let q = open_fixture();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("obsidian");
    assert_eq!(export_obsidian(&q, &out).await.unwrap(), out);
    let got = dir_files(&out);
    let want = dir_files(&fixture_dir().join("golden/obsidian"));
    assert_eq!(
        got.keys().collect::<Vec<_>>(),
        want.keys().collect::<Vec<_>>()
    );
    for (name, bytes) in &want {
        assert_same_text(&got[name], bytes, name);
    }
}

#[tokio::test]
async fn export_obsidian_keeps_other_files() {
    // Like the CRG, the exporter only writes its own pages and never deletes.
    let q = open_fixture();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("obsidian");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("my-notes.md"), "mine").unwrap();
    export_obsidian(&q, &out).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("my-notes.md")).unwrap(),
        "mine"
    );
}

#[test]
fn obsidian_slug_and_yaml_scalar_follow_crg() {
    assert_eq!(obsidian_slug("__init__"), "init");
    assert_eq!(obsidian_slug("Foo.Bar baz_qux"), "foobar-baz-qux");
    assert_eq!(obsidian_slug("!!!"), "unnamed");
    assert_eq!(obsidian_slug(&"a".repeat(150)).len(), 100);
    assert_eq!(yaml_scalar(&json!(3)), "3");
    assert_eq!(yaml_scalar(&json!(true)), "true");
    assert_eq!(yaml_scalar(&json!("a: \"b\"\n")), r#""a: \"b\"\n""#);
}
