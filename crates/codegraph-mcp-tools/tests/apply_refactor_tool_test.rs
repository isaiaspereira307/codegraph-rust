// ABOUTME: Integration tests for refactor(mode=rename) and the apply_refactor MCP tool.
// ABOUTME: Verifies CRG-shaped responses, that max_results/max_diff_files cut only the
// ABOUTME: response, dry-run preview preservation, and business errors as result dicts.

use codegraph_graph::refactor::{PendingRefactor, load_pending, open_pending};
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_mcp_tools::GraphToolExecutor;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;

const UTIL: &str = "def helper(x):\n    return x * 2\n";
const MAIN: &str = "from pkg.util import helper\n\nVALUE = helper(1)\n";

struct Fixture {
    _dir: TempDir,
    executor: GraphToolExecutor,
    root: PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let store = SqliteGraphStore::open(dir.path()).unwrap();
        let db = dir.path().join(".code-review-graph").join("graph.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let root_str = dir.path().display().to_string().replace('\\', "/");
        let util = format!("{root_str}/pkg/util.py");
        let main = format!("{root_str}/pkg/main.py");
        for (file, content) in [(&util, UTIL), (&main, MAIN)] {
            let path = std::path::Path::new(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
            conn.execute(
                "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
                 language, symbol, updated_at) VALUES ('File', ?1, ?1, ?1, 1, 3, NULL, ?1, 0)",
                rusqlite::params![file],
            )
            .unwrap();
        }
        // helper at util.py:1, the caller `main` at main.py:3
        conn.execute(
            "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
             language, symbol, updated_at) VALUES ('Function', 'helper', ?1, ?2, 1, 2, 'python', \
             'helper', 0)",
            rusqlite::params![format!("{util}::helper"), util],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
             language, symbol, updated_at) VALUES ('Function', 'main', ?1, ?2, 3, 3, 'python', \
             'main', 0)",
            rusqlite::params![format!("{main}::main"), main],
        )
        .unwrap();
        // The module-file and symbol-level IMPORTS_FROM edges, plus a bare CALLS edge.
        conn.execute(
            "INSERT INTO edges (kind, source_qualified, target_qualified, file_path, line, extra, \
             updated_at) VALUES ('IMPORTS_FROM', ?1, ?2, ?1, 1, '{}', 0)",
            rusqlite::params![main, util],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO edges (kind, source_qualified, target_qualified, file_path, line, extra, \
             updated_at) VALUES ('IMPORTS_FROM', ?1, ?2, ?1, 1, '{}', 0)",
            rusqlite::params![main, format!("{util}::helper")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO edges (kind, source_qualified, target_qualified, file_path, line, extra, \
             updated_at) VALUES ('CALLS', ?1, 'helper', ?2, 3, '{}', 0)",
            rusqlite::params![format!("{main}::main"), main],
        )
        .unwrap();
        drop(conn);
        let query = Arc::new(codegraph_graph::graph_query::GraphQuery::new(store));
        let executor = GraphToolExecutor::new(query);
        Self {
            _dir: dir,
            executor,
            root,
        }
    }

    async fn call(&self, tool: &str, params: Value) -> Value {
        self.executor.execute(tool, params).await.unwrap()
    }

    async fn rename(&self, old: &str, new: &str) -> Value {
        self.call(
            "refactor",
            json!({"mode": "rename", "old_name": old, "new_name": new}),
        )
        .await
    }

    async fn rename_id(&self, old: &str, new: &str) -> String {
        let resp = self.rename(old, new).await;
        resp["result"]["refactor_id"].as_str().unwrap().to_string()
    }

    /// Row count of the pending-preview database.
    fn pending_rows(&self) -> i64 {
        let conn = open_pending(&self.root).unwrap();
        conn.query_row("SELECT count(*) FROM cg_pending_refactors", [], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn save_preview(&self, id: &str, edits: Value) {
        let conn = open_pending(&self.root).unwrap();
        codegraph_graph::refactor::save_pending(
            &conn,
            &PendingRefactor {
                id: id.to_string(),
                created_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64,
                repo_root: self.root.display().to_string().replace('\\', "/"),
                old_name: "helper".to_string(),
                new_name: "renamed_helper".to_string(),
                edits: edits.to_string(),
            },
        )
        .unwrap();
    }
}

// ---------------------------------------------------------------------------
// refactor(mode=rename)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rename_response_matches_crg_shape() {
    let fx = Fixture::new().await;
    let resp = fx.rename("helper", "renamed_helper").await;
    let r = &resp["result"];
    assert_eq!(r["status"], "ok");
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.starts_with("Rename preview: helper -> renamed_helper, "));
    assert!(summary.contains("edit(s)."));
    let refactor_id = r["refactor_id"].as_str().unwrap();
    assert_eq!(refactor_id.len(), 8);
    assert!(refactor_id.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(summary.contains(&format!("apply_refactor_tool(refactor_id='{refactor_id}')")));
    assert_eq!(r["type"], "rename");
    assert_eq!(r["old_name"], "helper");
    assert_eq!(r["new_name"], "renamed_helper");
    assert!(
        r["qualified_name"]
            .as_str()
            .unwrap()
            .ends_with("pkg/util.py::helper")
    );
    assert!(r["stats"]["high"].as_i64().unwrap() >= 3);
    assert!(r["stats"]["medium"].is_i64());
    assert!(r["stats"]["low"].is_i64());
    assert!(r["created_at"].is_i64());
    let total = r["total"].as_u64().unwrap();
    assert!(total >= 3);
    let edits = r["edits"].as_array().unwrap();
    assert_eq!(edits.len() as u64, total);
    assert_eq!(r["truncated"], false);
    for edit in edits {
        for key in ["file", "line", "column", "old", "new", "site", "confidence"] {
            assert!(edit.get(key).is_some(), "edit omits {key}");
        }
    }
    assert!(
        edits
            .iter()
            .any(|e| e["file"].as_str().unwrap().ends_with("util.py"))
    );
    assert!(
        edits
            .iter()
            .any(|e| e["file"].as_str().unwrap().ends_with("main.py"))
    );
}

#[tokio::test]
async fn rename_not_found_is_a_not_found_status() {
    let fx = Fixture::new().await;
    let resp = fx.rename("no_such_symbol", "x").await;
    let r = &resp["result"];
    assert_eq!(r["status"], "not_found");
    assert_eq!(r["summary"], "No node found matching 'no_such_symbol'.");
}

#[tokio::test]
async fn max_results_cuts_only_the_response() {
    let fx = Fixture::new().await;
    let resp = fx
        .call(
            "refactor",
            json!({
                "mode": "rename",
                "old_name": "helper",
                "new_name": "renamed_helper",
                "max_results": 1
            }),
        )
        .await;
    let r = &resp["result"];
    let total = r["total"].as_u64().unwrap();
    assert!(total >= 3, "{total}");
    assert_eq!(r["edits"].as_array().unwrap().len(), 1);
    assert_eq!(r["truncated"], true);
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains(&format!(", showing 1 of {total}"))
    );
    // The stored preview keeps every edit.
    let refactor_id = r["refactor_id"].as_str().unwrap();
    let conn = open_pending(&fx.root).unwrap();
    let stored = load_pending(&conn, refactor_id).unwrap().unwrap();
    let stored_edits: Vec<Value> = serde_json::from_str(&stored.edits).unwrap();
    assert_eq!(stored_edits.len() as u64, total);
}

#[tokio::test]
async fn rename_is_persisted_exactly_once() {
    let fx = Fixture::new().await;
    let id = fx.rename_id("helper", "renamed_helper").await;
    let conn = open_pending(&fx.root).unwrap();
    assert!(load_pending(&conn, &id).unwrap().is_some());
    assert_eq!(fx.pending_rows(), 1, "the executor must not save twice");
}

#[tokio::test]
async fn tools_are_uncached() {
    // Each rename must allocate a fresh refactor_id: a cached response would
    // replay the first preview and break apply_refactor.
    let fx = Fixture::new().await;
    let first = fx.rename_id("helper", "renamed_helper").await;
    let second = fx.rename_id("helper", "renamed_helper").await;
    assert_ne!(first, second);
}

// ---------------------------------------------------------------------------
// apply_refactor
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apply_dry_run_keeps_preview() {
    let fx = Fixture::new().await;
    let id = fx.rename_id("helper", "renamed_helper").await;
    let resp = fx
        .call(
            "apply_refactor",
            json!({"refactor_id": id, "dry_run": true}),
        )
        .await;
    let r = &resp["result"];
    assert_eq!(r["status"], "ok");
    assert_eq!(r["dry_run"], true);
    assert_eq!(r["applied"], 0, "a dry run never reports applied edits");
    let edits_applied = r["edits_applied"].as_u64().unwrap();
    assert!(edits_applied >= 3, "{edits_applied}");
    assert_eq!(r["files_modified"].as_array().unwrap().len(), 0);
    let would = r["would_modify"].as_array().unwrap();
    assert!(
        would
            .iter()
            .any(|f| f.as_str().unwrap().ends_with("util.py"))
    );
    let diffs = r["diffs"].as_object().unwrap();
    assert_eq!(diffs.len(), would.len(), "one diff per file");
    let util_diff = diffs
        .values()
        .find(|d| d.as_str().unwrap().contains("def renamed_helper"))
        .unwrap()
        .as_str()
        .unwrap();
    assert!(util_diff.starts_with("--- a/"));
    assert!(util_diff.contains("-def helper(x):"));
    assert!(util_diff.contains("+def renamed_helper(x):"));
    assert!(r.get("diffs_truncated").is_none());
    // The preview stays valid and a real apply with the same id works (#176).
    let conn = open_pending(&fx.root).unwrap();
    assert!(load_pending(&conn, &id).unwrap().is_some());
    let util_path = fx.root.join("pkg/util.py");
    assert_eq!(std::fs::read_to_string(&util_path).unwrap(), UTIL);

    let resp = fx.call("apply_refactor", json!({"refactor_id": id})).await;
    let r = &resp["result"];
    assert_eq!(r["status"], "ok");
    assert_eq!(r["applied"], edits_applied);
    assert_eq!(r["edits_applied"], edits_applied);
    assert!(r.get("dry_run").is_none());
    assert!(r.get("would_modify").is_none());
    assert!(r.get("diffs").is_none());
    let modified = r["files_modified"].as_array().unwrap();
    assert!(
        modified
            .iter()
            .any(|f| f.as_str().unwrap().ends_with("util.py"))
    );
    let content = std::fs::read_to_string(&util_path).unwrap();
    assert!(content.contains("def renamed_helper(x):"));
    let conn = open_pending(&fx.root).unwrap();
    assert!(
        load_pending(&conn, &id).unwrap().is_none(),
        "preview consumed"
    );
}

#[tokio::test]
async fn max_diff_files_cuts_only_the_diffs() {
    let fx = Fixture::new().await;
    let id = fx.rename_id("helper", "renamed_helper").await;
    let resp = fx
        .call(
            "apply_refactor",
            json!({"refactor_id": id, "dry_run": true, "max_diff_files": 1}),
        )
        .await;
    let r = &resp["result"];
    let would = r["would_modify"].as_array().unwrap();
    assert_eq!(would.len(), 2, "would_modify lists every file");
    assert_eq!(r["edits_applied"].as_u64().unwrap() >= 3, true);
    let diffs = r["diffs"].as_object().unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(r["diffs_total"], would.len());
    assert_eq!(r["diffs_truncated"], true);
}

#[tokio::test]
async fn apply_outside_root_is_rejected() {
    let fx = Fixture::new().await;
    let outside = "/definitely/not/inside/the/repo/example.py";
    assert!(!fx.root.join(outside).exists());
    fx.save_preview(
        "outsid1",
        json!([{
            "file": outside,
            "line": 1,
            "old": "x",
            "new": "y",
            "site": "definition",
            "confidence": "high"
        }]),
    );
    let resp = fx
        .call("apply_refactor", json!({"refactor_id": "outsid1"}))
        .await;
    let r = &resp["result"];
    // A business error, not an MCP protocol error: the response is a dict.
    assert_eq!(r["status"], "error");
    assert_eq!(
        r["error"],
        format!("Edit path '{outside}' is outside repo root.")
    );
}

#[tokio::test]
async fn apply_unknown_id_is_a_business_error() {
    let fx = Fixture::new().await;
    let resp = fx
        .call("apply_refactor", json!({"refactor_id": "ffffffff"}))
        .await;
    let r = &resp["result"];
    assert_eq!(r["status"], "error");
    assert_eq!(r["error"], "Refactor 'ffffffff' not found or expired.");
}
