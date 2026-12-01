// ABOUTME: Golden parity tests for dead_code/suggest against code-review-graph v2.4.0 outputs.
// ABOUTME: Loads fixtures produced by scripts/parity/refactor/crg_golden.py and compares full JSON.

use serde_json::Value;
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/refactor")
        .join(name)
}

fn load_json(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture(name)).unwrap()).unwrap()
}

fn run(db_name: &str, root: &std::path::Path) -> Value {
    let conn = rusqlite::Connection::open(fixture(db_name)).unwrap();
    let dead = codegraph_graph::refactor::find_dead_code(&conn, root, None, None).unwrap();
    let suggest = codegraph_graph::refactor::suggest_refactorings(&conn, root).unwrap();
    serde_json::json!({
        "dead_code": serde_json::to_value(dead).unwrap(),
        "suggest": serde_json::to_value(suggest).unwrap(),
    })
}

fn normalize(v: &mut Value) {
    // Normalize path separators/root differences are not expected in these fixtures,
    // but keep comparison stable by round-tripping through serde_json Value.
    *v = serde_json::from_str(&serde_json::to_string(v).unwrap()).unwrap();
}

#[test]
fn corpus_golden_matches_crg() {
    let mut expected = load_json("corpus.json");
    // corpus root is embedded in graph paths; derive from any dead/suggest symbol path by walking up from fixture.
    let db = fixture("graph.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let file_path: String = conn
        .query_row(
            "SELECT file_path FROM nodes WHERE kind='File' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // file_path is <root>/app.py
    let root = std::path::Path::new(&file_path)
        .parent()
        .unwrap()
        .to_path_buf();
    let mut actual = run("graph.db", &root);
    normalize(&mut expected);
    normalize(&mut actual);
    assert_eq!(actual, expected);
}

#[test]
fn visualize_golden_matches_crg() {
    let mut expected = load_json("visualize.json");
    let root = std::path::PathBuf::from("/tmp/cgviz.SVKXpt");
    let mut actual = run("../visualize/graph.db", &root);
    normalize(&mut expected);
    normalize(&mut actual);
    assert_eq!(actual, expected);
}
