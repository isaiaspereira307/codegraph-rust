// ABOUTME: Integration tests for the refactor MCP tool (dead_code/suggest/rename modes).
// ABOUTME: Verifies CRG-shaped responses, truncation, minimal projection, and error cases.

use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_mcp_tools::GraphToolExecutor;
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    executor: GraphToolExecutor,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteGraphStore::open(dir.path()).unwrap();
        let db = dir.path().join(".code-review-graph").join("graph.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        // 3 dead functions, 1 live caller
        for (name, line) in [
            ("dead_a", 10i64),
            ("dead_b", 20),
            ("dead_c", 30),
            ("caller", 40),
            ("main", 50),
        ] {
            let qn = format!("{}/app.py::{name}", dir.path().display());
            let fp = format!("{}/app.py", dir.path().display());
            conn.execute(
                "INSERT INTO nodes (kind,name,qualified_name,file_path,line_start,line_end,is_test,language,extra,updated_at) \
                 VALUES ('Function',?1,?2,?3,?4,?5,0,'python','{}',0)",
                rusqlite::params![name, qn, fp, line, line + 5],
            )
            .unwrap();
        }
        let root = dir.path().display().to_string();
        // main calls caller, so caller is not dead; dead_a/b/c remain dead
        conn.execute(
            "INSERT INTO edges (kind,source_qualified,target_qualified,file_path,line,extra,updated_at) VALUES ('CALLS',?1,?2,?3,1,'{}',0)",
            rusqlite::params![
                format!("{root}/app.py::main"),
                format!("{root}/app.py::caller"),
                format!("{root}/app.py")
            ],
        )
        .unwrap();
        drop(conn);
        let query = Arc::new(codegraph_graph::graph_query::GraphQuery::new(store));
        let executor = GraphToolExecutor::new(query);
        Self {
            _dir: dir,
            executor,
        }
    }

    async fn call(&self, params: serde_json::Value) -> serde_json::Value {
        self.executor.execute("refactor", params).await.unwrap()
    }
}

#[tokio::test]
async fn dead_code_response_matches_crg_shape() {
    let fx = Fixture::new().await;
    let resp = fx.call(json!({"mode":"dead_code"})).await;
    let r = &resp["result"];
    assert_eq!(r["status"], "ok");
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("Found 3 dead code symbol(s)")
    );
    let items = r["dead_code"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let first = &items[0];
    for k in [
        "name",
        "qualified_name",
        "kind",
        "file",
        "file_path",
        "relative_path",
        "line",
        "language",
    ] {
        assert!(first.get(k).is_some(), "missing {k}");
    }
    assert_eq!(r["total"], 3);
    assert_eq!(r["truncated"], false);
}

#[tokio::test]
async fn max_results_truncates_response_only() {
    let fx = Fixture::new().await;
    let resp = fx.call(json!({"mode":"dead_code","max_results":2})).await;
    let r = &resp["result"];
    assert_eq!(r["total"], 3);
    assert_eq!(r["truncated"], true);
    assert_eq!(r["dead_code"].as_array().unwrap().len(), 2);
    assert!(r["summary"].as_str().unwrap().contains(", showing 2 of 3"));
}

#[tokio::test]
async fn minimal_projects_fields() {
    let fx = Fixture::new().await;
    let resp = fx
        .call(json!({"mode":"dead_code","detail_level":"minimal"}))
        .await;
    let first = &resp["result"]["dead_code"][0];
    let keys: std::collections::BTreeSet<_> = first.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        std::collections::BTreeSet::from([
            "kind".into(),
            "line".into(),
            "name".into(),
            "relative_path".into()
        ])
    );
}

#[tokio::test]
async fn invalid_mode_is_an_error() {
    let fx = Fixture::new().await;
    let resp = fx.call(json!({"mode":"bogus"})).await;
    let r = &resp["result"];
    assert_eq!(r["status"], "error");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("Invalid mode 'bogus'")
    );
}

#[tokio::test]
async fn rename_requires_both_names_and_reports_a_missing_target() {
    let fx = Fixture::new().await;
    let missing = fx.call(json!({"mode":"rename"})).await;
    assert_eq!(
        missing["result"]["error"],
        "rename mode requires both old_name and new_name."
    );
    // No symbol named `a` in this fixture: the CRG answers not_found.
    let not_found = fx
        .call(json!({"mode":"rename","old_name":"a","new_name":"b"}))
        .await;
    assert_eq!(not_found["result"]["status"], "not_found");
    assert_eq!(
        not_found["result"]["summary"],
        "No node found matching 'a'."
    );
}

#[tokio::test]
async fn foreign_repo_root_is_rejected() {
    let fx = Fixture::new().await;
    let resp = fx
        .call(json!({"mode":"dead_code","repo_root":"/tmp/not-the-project"}))
        .await;
    let r = &resp["result"];
    assert_eq!(r["status"], "error");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("not the served project root")
    );
}
