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

/// Normalizes the rename golden's absolute paths into `REPO/...` relative form.
fn strip_repo_prefix(repo: &std::path::Path, text: &str) -> String {
    text.replace(&format!("{}/", repo.display()), "REPO/")
}

/// Builds the rename repo at the stable root the committed graph.db was written
/// against (`/tmp/crg-refactor-rename`), so the fixture has no machine-specific
/// paths. Idempotent and thread-safe: the two rename tests share one build.
fn rename_fixture_root() -> std::path::PathBuf {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = std::path::PathBuf::from("/tmp/crg-refactor-rename");
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        copy_tree(&fixture("rename/repo"), &root).unwrap();
        std::fs::create_dir_all(root.join(".code-review-graph")).unwrap();
        std::fs::copy(
            fixture("rename/graph.db"),
            root.join(".code-review-graph/graph.db"),
        )
        .unwrap();
        root
    })
    .clone()
}

/// Recursively copies `src` into `dst` (dst may not exist yet).
fn copy_tree(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[test]
fn rename_golden_matches_crg() {
    let expected = load_json("rename/rename.json");
    let root = rename_fixture_root();
    let db = root.join(".code-review-graph").join("graph.db");
    let conn = rusqlite::Connection::open(&db).unwrap();

    let mut actual = serde_json::Map::new();
    for (old_name, new_name) in [
        ("helper", "renamed_helper"),
        ("app.py::helper", "renamed_app_helper"),
        ("Widget.render", "show"),
        ("used", "used_fn"),
        ("util_helper", "renamed_util_helper"),
        ("live", "stay_live"),
        ("lib.ts::helper", "ts_helper"),
        ("localCount", "totalCount"),
    ] {
        let value =
            match codegraph_graph::refactor::rename_preview(&conn, &root, old_name, new_name) {
                Ok(mut preview) => {
                    preview.refactor_id = "REFID".to_string();
                    preview.created_at = 0;
                    let mut json = serde_json::to_value(&preview).unwrap();
                    for edit in json["edits"].as_array_mut().unwrap() {
                        let file = edit["file"].as_str().unwrap().to_string();
                        edit["file"] = serde_json::Value::String(strip_repo_prefix(&root, &file));
                    }
                    if let Some(serde_json::Value::String(qn)) = json.get_mut("qualified_name") {
                        *qn = strip_repo_prefix(&root, qn);
                    }
                    json
                }
                Err(_) => serde_json::Value::Null,
            };
        actual.insert(old_name.to_string(), value);
    }
    let actual = serde_json::Value::Object(actual);

    let expected_targets = expected["targets"].as_object().unwrap();
    let actual_targets = actual.as_object().unwrap();
    assert_eq!(
        expected_targets.len(),
        actual_targets.len(),
        "target count mismatch"
    );
    for (name, exp) in expected_targets {
        let act = actual_targets.get(name).unwrap();
        assert_eq!(act, exp, "rename target {name} diverges from the CRG");
    }
}

#[test]
fn rename_apply_golden_matches_crg() {
    let expected = load_json("rename/rename.json");
    let root = rename_fixture_root();
    let db = root.join(".code-review-graph").join("graph.db");
    let conn = rusqlite::Connection::open(&db).unwrap();

    let preview = codegraph_graph::refactor::rename_preview(&conn, &root, "Widget.render", "show")
        .expect("Widget.render preview");
    let mut actual = serde_json::to_value(
        codegraph_graph::refactor::apply_refactor(&root, &preview.refactor_id, true, 25).unwrap(),
    )
    .unwrap();

    // Normalize absolute paths to the golden's REPO/ form.
    if let Some(files) = actual.get_mut("diffs") {
        match files {
            serde_json::Value::Object(map) => {
                let remapped: serde_json::Map<String, serde_json::Value> = map
                    .iter()
                    .map(|(k, v)| {
                        (
                            strip_repo_prefix(&root, k),
                            serde_json::Value::String(strip_repo_prefix(
                                &root,
                                v.as_str().unwrap_or_default(),
                            )),
                        )
                    })
                    .collect();
                *files = serde_json::Value::Object(remapped);
            }
            serde_json::Value::Array(list) => {
                for item in list.iter_mut() {
                    let text = item.as_str().unwrap_or_default().to_string();
                    *item = serde_json::Value::String(strip_repo_prefix(&root, &text));
                }
            }
            _ => {}
        }
    }
    for key in ["would_modify", "files_modified"] {
        if let Some(list) = actual.get_mut(key).and_then(|v| v.as_array_mut()) {
            for item in list.iter_mut() {
                let text = item.as_str().unwrap_or_default().to_string();
                *item = serde_json::Value::String(strip_repo_prefix(&root, &text));
            }
        }
    }

    let expected_apply = expected["apply"]["result"].as_object().unwrap();
    let actual_map = actual.as_object().unwrap();
    // The struct now serializes the CRG's exact keys: `applied: 0` +
    // `edits_applied: n` on a dry run, `diffs` as a map keyed by file.
    for (key, exp) in expected_apply {
        let act = actual_map
            .get(key)
            .unwrap_or_else(|| panic!("apply result missing key {key}"));
        assert_eq!(act, exp, "apply key {key} diverges from the CRG");
    }
    assert_eq!(
        actual_map.len(),
        expected_apply.len(),
        "apply key sets differ (truncated must be omitted when false)"
    );
}
