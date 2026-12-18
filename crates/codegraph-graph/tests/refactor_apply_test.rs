// ABOUTME: Tests for apply_refactor, ported from code-review-graph refactor tests.
// ABOUTME: Hand-built pending previews in refactors.db plus real files under a temp root.

use codegraph_graph::refactor::{PendingRefactor, open_pending, save_pending};
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tempfile::TempDir;

struct Repo {
    _dir: TempDir,
    #[allow(dead_code)]
    conn: Connection,
    root: PathBuf,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let conn = Connection::open(root.join("graph.db")).unwrap();
        conn.execute_batch("CREATE TABLE nodes (id INTEGER PRIMARY KEY);")
            .unwrap();
        Repo {
            _dir: dir,
            conn,
            root,
        }
    }

    /// A repo whose root is reached through a symlinked directory, like the
    /// macOS temp dir (`/var` -> `/private/var`).
    fn new_via_symlink() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let root = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &root).unwrap();
        let conn = Connection::open(root.join("graph.db")).unwrap();
        conn.execute_batch("CREATE TABLE nodes (id INTEGER PRIMARY KEY);")
            .unwrap();
        Repo {
            _dir: dir,
            conn,
            root,
        }
    }

    fn abs(&self, rel: &str) -> String {
        self.root.join(rel).to_string_lossy().replace('\\', "/")
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> String {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().replace('\\', "/")
    }

    /// Saves a pending preview by hand, like the CRG tests fill
    /// `_pending_refactors` directly.
    fn save_preview(&self, id: &str, edits: serde_json::Value, created_at: i64) {
        let pending = open_pending(&self.root).unwrap();
        save_pending(
            &pending,
            &PendingRefactor {
                id: id.to_string(),
                created_at,
                repo_root: self.root.to_string_lossy().replace('\\', "/"),
                old_name: "old_func".to_string(),
                new_name: "new_func".to_string(),
                edits: edits.to_string(),
            },
        )
        .unwrap();
    }

    fn edit(
        &self,
        file: &str,
        line: i64,
        column: Option<i64>,
        old: &str,
        new: &str,
    ) -> serde_json::Value {
        let mut edit = json!({
            "file": file,
            "line": line,
            "old": old,
            "new": new,
            "site": "definition",
            "confidence": "high",
        });
        if let Some(column) = column {
            edit["column"] = json!(column);
        }
        edit
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn apply(
    repo: &Repo,
    id: &str,
    dry_run: bool,
    max_diff_files: i64,
) -> anyhow::Result<codegraph_graph::refactor::ApplyResult> {
    codegraph_graph::refactor::apply_refactor(&repo.root, id, dry_run, max_diff_files)
}

// ---------------------------------------------------------------------------
// Ported from test_refactor.py TestApplyRefactor
// ---------------------------------------------------------------------------

#[test]
fn apply_writes_the_files_and_consumes_the_preview() {
    let repo = Repo::new();
    let target = repo.write("example.py", b"def old_func():\n    pass\n");
    repo.save_preview(
        "success1",
        json!([repo.edit(&target, 1, None, "old_func", "new_func")]),
        now(),
    );

    let result = apply(&repo, "success1", false, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.applied, 1);
    assert_eq!(result.edits_applied, 1);
    assert_eq!(result.diffs, None);
    assert_eq!(result.files_modified, vec![target.clone()]);
    assert!(result.dry_run.is_none());

    let content = std::fs::read_to_string(&target).unwrap();
    assert!(content.contains("new_func"));
    assert!(!content.contains("old_func"));

    // The preview is consumed after a real apply.
    let pending = open_pending(&repo.root).unwrap();
    assert!(
        codegraph_graph::refactor::load_pending(&pending, "success1")
            .unwrap()
            .is_none()
    );
}

#[test]
fn dry_run_returns_diff_without_writing_and_keeps_the_preview() {
    // Ported from `test_apply_refactor_dry_run_returns_diff_without_writing`
    // (#176): dry run writes nothing, keeps the refactor_id valid, and a real
    // apply can follow using the same id.
    let repo = Repo::new();
    let target = repo.write("example.py", b"def old_func():\n    pass\n");
    let original = "def old_func():\n    pass\n";
    repo.save_preview(
        "dryrun1",
        json!([repo.edit(&target, 1, None, "old_func", "new_func")]),
        now(),
    );

    let result = apply(&repo, "dryrun1", true, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.dry_run, Some(true));
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_applied, 1);
    assert_eq!(result.files_modified.len(), 0, "nothing written yet");
    assert_eq!(result.would_modify, Some(vec![target.clone()]));
    assert_eq!(result.diffs.as_ref().map(|d| d.len()), Some(1));
    let diff = result.diffs.as_ref().unwrap().values().next().unwrap();
    assert!(diff.contains("-def old_func():"));
    assert!(diff.contains("+def new_func():"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), original);

    // The refactor_id is still valid.
    let pending = open_pending(&repo.root).unwrap();
    assert!(
        codegraph_graph::refactor::load_pending(&pending, "dryrun1")
            .unwrap()
            .is_some()
    );

    // A real apply with the same id works.
    let real = apply(&repo, "dryrun1", false, 25).unwrap();
    assert_eq!(real.status, "ok");
    assert_eq!(real.applied, 1);
    assert_eq!(real.files_modified.len(), 1);
    let content = std::fs::read_to_string(&target).unwrap();
    assert!(content.contains("new_func"));
    assert!(!content.contains("old_func"));
}

#[test]
fn dry_run_with_no_edits() {
    let repo = Repo::new();
    repo.save_preview("dryrun-empty", json!([]), now());
    let result = apply(&repo, "dryrun-empty", true, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.dry_run, Some(true));
    assert_eq!(result.would_modify, Some(Vec::new()));
    assert_eq!(result.diffs, Some(BTreeMap::new()));
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_applied, 0);
}

#[test]
fn unknown_refactor_id_is_rejected() {
    let repo = Repo::new();
    let result = apply(&repo, "nonexistent_id", false, 25);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("not found or expired"), "{error}");
}

#[test]
fn expired_preview_is_rejected() {
    let repo = Repo::new();
    let target = repo.write("example.py", b"def old_func():\n    pass\n");
    repo.save_preview(
        "expired1",
        json!([repo.edit(&target, 1, None, "old_func", "new_func")]),
        now() - 700,
    );
    let result = apply(&repo, "expired1", false, 25);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("not found or expired"), "{error}");
}

// ---------------------------------------------------------------------------
// Ported from test_rename_imports.py TestApplyIsExact
// ---------------------------------------------------------------------------

#[test]
fn column_that_no_longer_matches_is_skipped() {
    let repo = Repo::new();
    let target = repo.write("m.py", b"x = 1\nhelper_count = helper()\n");
    repo.save_preview(
        "stale",
        json!([
            repo.edit(&target, 2, Some(1), "helper", "double"),
            repo.edit(&target, 1, Some(1), "helper", "double"),
            repo.edit(&target, 2, Some(16), "helper", "double"),
        ]),
        now(),
    );
    let result = apply(&repo, "stale", false, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.applied, 1);
    assert_eq!(result.edits_skipped, Some(2));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "x = 1\nhelper_count = double()\n"
    );
}

#[test]
fn edit_without_column_takes_the_whole_word_on_its_line() {
    let repo = Repo::new();
    let target = repo.write("m.py", b"helper = 1\nhelper_count = helper()\n");
    repo.save_preview(
        "lineonly",
        json!([repo.edit(&target, 2, None, "helper", "double")]),
        now(),
    );
    let result = apply(&repo, "lineonly", false, 25).unwrap();
    assert_eq!(result.applied, 1);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "helper = 1\nhelper_count = double()\n"
    );
}

#[test]
fn missing_name_on_the_line_is_not_replaced_elsewhere() {
    let repo = Repo::new();
    let target = repo.write("m.py", b"x = 1\nhelper()\n");
    repo.save_preview(
        "elsewhere",
        json!([repo.edit(&target, 1, None, "helper", "double")]),
        now(),
    );
    let result = apply(&repo, "elsewhere", false, 25).unwrap();
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_skipped, Some(1));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "x = 1\nhelper()\n"
    );
}

#[test]
fn duplicate_edit_applies_once() {
    // The same place twice: one replacement (the CRG counts neither a second
    // application nor a skip).
    let repo = Repo::new();
    let target = repo.write("m.py", b"helper helper\n");
    repo.save_preview(
        "twice",
        json!([
            repo.edit(&target, 1, Some(1), "helper", "double"),
            repo.edit(&target, 1, Some(1), "helper", "double"),
        ]),
        now(),
    );
    let result = apply(&repo, "twice", false, 25).unwrap();
    assert_eq!(result.applied, 1);
    assert_eq!(result.edits_skipped, None);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "double helper\n");
}

#[test]
fn file_that_is_not_utf8_is_left_alone() {
    let repo = Repo::new();
    let original: Vec<u8> = vec![
        b'#', b' ', b'c', b'a', b'f', 0xe9, b'\n', b'h', b'e', b'l', b'p', b'e', b'r', b'(', b')',
        b'\n',
    ];
    let target = repo.write("m.py", &original);
    repo.save_preview(
        "latin1",
        json!([repo.edit(&target, 2, Some(1), "helper", "double")]),
        now(),
    );
    let result = apply(&repo, "latin1", false, 25).unwrap();
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_skipped, Some(1));
    assert_eq!(std::fs::read(&target).unwrap(), original);
}

#[test]
fn bom_and_crlf_are_preserved() {
    let repo = Repo::new();
    let original = "\u{feff}def old_func():\r\n    pass\r\n";
    let target = repo.write("m.py", original.as_bytes());
    repo.save_preview(
        "crlf",
        json!([repo.edit(&target, 1, Some(5), "old_func", "new_func")]),
        now(),
    );
    let result = apply(&repo, "crlf", false, 25).unwrap();
    assert_eq!(result.applied, 1);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        "\u{feff}def new_func():\r\n    pass\r\n".as_bytes()
    );
}

#[test]
fn unicode_column_is_character_based() {
    // The column counts characters, never bytes: `日本語` before the name
    // shifts the byte offset but not the character column.
    let repo = Repo::new();
    let target = repo.write("m.py", "x = \"日本語\"; helper(1)\n".as_bytes());
    repo.save_preview(
        "uni",
        json!([repo.edit(&target, 1, Some(12), "helper", "double")]),
        now(),
    );
    let result = apply(&repo, "uni", false, 25).unwrap();
    assert_eq!(result.applied, 1);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "x = \"日本語\"; double(1)\n"
    );
}

// ---------------------------------------------------------------------------
// Path safety
// ---------------------------------------------------------------------------

#[test]
fn path_outside_repo_root_is_rejected() {
    let repo = Repo::new();
    repo.save_preview(
        "traversal",
        json!([repo.edit("/etc/passwd", 1, Some(1), "old", "new")]),
        now(),
    );
    let result = apply(&repo, "traversal", false, 25);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("is outside repo root"), "{error}");
    assert!(error.contains("/etc/passwd"), "{error}");
}

#[test]
fn symlink_outside_root_is_rejected() {
    let repo = Repo::new();
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("target.py");
    std::fs::write(&outside, b"def old_func():\n    pass\n").unwrap();
    let link = repo.root.join("link.py");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let link_path = link.to_string_lossy().replace('\\', "/");
    repo.save_preview(
        "symlink",
        json!([repo.edit(&link_path, 1, Some(5), "old_func", "new_func")]),
        now(),
    );
    let result = apply(&repo, "symlink", false, 25);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("is outside repo root"), "{error}");
    // The target file outside the root is untouched.
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "def old_func():\n    pass\n"
    );
}

#[test]
fn file_that_vanished_since_the_preview_is_skipped() {
    let repo = Repo::new();
    let missing = repo.abs("gone.py");
    repo.save_preview(
        "vanished",
        json!([repo.edit(&missing, 1, Some(5), "old_func", "new_func")]),
        now(),
    );
    let result = apply(&repo, "vanished", false, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_skipped, Some(1));
}

#[test]
fn vanished_file_under_a_symlinked_root_is_skipped() {
    let repo = Repo::new_via_symlink();
    let missing = repo.abs("gone.py");
    repo.save_preview(
        "vanished_link",
        json!([repo.edit(&missing, 1, Some(5), "old_func", "new_func")]),
        now(),
    );
    let result = apply(&repo, "vanished_link", false, 25).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.applied, 0);
    assert_eq!(result.edits_skipped, Some(1));
}

#[test]
fn missing_path_escaping_a_symlinked_root_is_rejected() {
    let repo = Repo::new_via_symlink();
    let escaping = repo.abs("missing_dir/../../outside.py");
    repo.save_preview(
        "escape_link",
        json!([repo.edit(&escaping, 1, Some(5), "old_func", "new_func")]),
        now(),
    );
    let error = apply(&repo, "escape_link", false, 25)
        .unwrap_err()
        .to_string();
    assert!(error.contains("is outside repo root"), "{error}");
}

// ---------------------------------------------------------------------------
// Diff format (difflib parity)
// ---------------------------------------------------------------------------

#[test]
fn diff_text_matches_difflib_byte_for_byte() {
    let repo = Repo::new();
    let target = repo.write("example.py", b"def old_func():\n    pass\n");
    repo.save_preview(
        "gold",
        json!([repo.edit(&target, 1, None, "old_func", "new_func")]),
        now(),
    );
    let result = apply(&repo, "gold", true, 25).unwrap();
    let expected = format!(
        "--- a/{target}\n+++ b/{target}\n@@ -1,2 +1,2 @@\n-def old_func():\n+def new_func():\n     pass\n"
    );
    assert_eq!(
        result.diffs.as_ref().unwrap().values().next().unwrap(),
        &expected
    );
}

#[test]
fn multi_hunk_diff_groups_far_apart_changes() {
    // Two renames separated by more than 2*n context lines produce two hunks,
    // exactly as difflib's get_grouped_opcodes groups them.
    let repo = Repo::new();
    let mut original = String::from("def old_func():\n");
    for i in 2..=11 {
        original.push_str(&format!("# filler {i}\n"));
    }
    original.push_str("old_func(2)\n");
    let target = repo.write("multi.py", original.as_bytes());
    repo.save_preview(
        "multi",
        json!([
            repo.edit(&target, 1, Some(5), "old_func", "new_func"),
            repo.edit(&target, 12, Some(1), "old_func", "new_func"),
        ]),
        now(),
    );
    let result = apply(&repo, "multi", true, 25).unwrap();
    assert_eq!(result.diffs.as_ref().map(|d| d.len()), Some(1));
    let expected = format!(
        "--- a/{target}\n+++ b/{target}\n@@ -1,4 +1,4 @@\n-def old_func():\n+def new_func():\n # filler 2\n # filler 3\n # filler 4\n@@ -9,4 +9,4 @@\n # filler 9\n # filler 10\n # filler 11\n-old_func(2)\n+new_func(2)\n"
    );
    assert_eq!(
        result.diffs.as_ref().unwrap().values().next().unwrap(),
        &expected
    );
}

#[test]
fn max_diff_files_cuts_only_the_diffs() {
    let repo = Repo::new();
    let file_a = repo.write("a.py", b"def old_func():\n    pass\n");
    let file_b = repo.write("b.py", b"def old_func():\n    pass\n");
    repo.save_preview(
        "cap",
        json!([
            repo.edit(&file_a, 1, None, "old_func", "new_func"),
            repo.edit(&file_b, 1, None, "old_func", "new_func"),
        ]),
        now(),
    );
    let result = apply(&repo, "cap", true, 1).unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.diffs.as_ref().map(|d| d.len()), Some(1));
    assert!(result.truncated);
    assert_eq!(result.edits_applied, 2, "the edits are not cut");
    assert_eq!(
        result.would_modify,
        Some(vec![file_a.clone(), file_b.clone()])
    );

    // Under the cap nothing is truncated.
    let result = apply(&repo, "cap", true, 25).unwrap();
    assert_eq!(result.diffs.as_ref().map(|d| d.len()), Some(2));
    assert!(!result.truncated);

    // Nothing changed on disk: dry run never writes.
    assert!(
        std::fs::read_to_string(&file_a)
            .unwrap()
            .contains("old_func")
    );

    // The cap also holds on the real write path (no diffs are returned there).
    let result = apply(&repo, "cap", false, 1).unwrap();
    assert_eq!(result.applied, 2);
    assert_eq!(result.diffs, None);
    assert_eq!(result.files_modified.len(), 2);
}

#[test]
fn real_apply_uses_the_exact_column() {
    // Two occurrences on one line: only the column-marked one is replaced.
    let repo = Repo::new();
    let target = repo.write("m.py", b"helper(helper)\n");
    repo.save_preview(
        "twice-oneline",
        json!([repo.edit(&target, 1, Some(8), "helper", "double")]),
        now(),
    );
    let result = apply(&repo, "twice-oneline", false, 25).unwrap();
    assert_eq!(result.applied, 1);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "helper(double)\n"
    );
}
