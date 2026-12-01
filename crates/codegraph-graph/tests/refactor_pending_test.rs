// ABOUTME: Tests for the pending rename-preview database (refactors.db).
// ABOUTME: Checks save/load/delete, 8-hex ids, TTL and coexistence with graph.db.

use codegraph_graph::refactor::pending::{
    PendingRefactor, cleanup_expired, delete_pending, load_pending, open_pending, save_pending,
};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn sample(id: &str, created_at: i64) -> PendingRefactor {
    PendingRefactor {
        id: id.to_string(),
        created_at,
        repo_root: "/repo".to_string(),
        old_name: "helper".to_string(),
        new_name: "new_helper".to_string(),
        edits: r#"[{"file":"/repo/utils.py","line":10,"column":5,"old":"helper","new":"new_helper","site":"definition","confidence":"high"}]"#.to_string(),
    }
}

#[test]
fn save_load_and_delete_pending() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open_pending(dir.path()).unwrap();
    let p = sample("abcd1234", now());
    save_pending(&conn, &p).unwrap();
    let loaded = load_pending(&conn, "abcd1234").unwrap().unwrap();
    assert_eq!(loaded.id, p.id);
    assert_eq!(loaded.created_at, p.created_at);
    assert_eq!(loaded.repo_root, p.repo_root);
    assert_eq!(loaded.old_name, p.old_name);
    assert_eq!(loaded.new_name, p.new_name);
    assert_eq!(loaded.edits, p.edits);
    delete_pending(&conn, "abcd1234").unwrap();
    assert!(load_pending(&conn, "abcd1234").unwrap().is_none());
}

#[test]
fn pending_id_is_eight_lowercase_hex_characters() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let conn = open_pending(root).unwrap();
    for _ in 0..32 {
        let p = sample(
            &codegraph_graph::refactor::pending::new_pending_id(&conn).unwrap(),
            now(),
        );
        assert_eq!(p.id.len(), 8);
        assert!(
            p.id.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        save_pending(&conn, &p).unwrap();
    }
}

#[test]
fn expiry_uses_strict_600_second_ttl() {
    let dir = tempfile::tempdir().unwrap();
    let conn = open_pending(dir.path()).unwrap();
    let t = now();
    save_pending(&conn, &sample("alive599", t - 599)).unwrap();
    save_pending(&conn, &sample("expired601", t - 601)).unwrap();
    assert_eq!(cleanup_expired(&conn, t, 600).unwrap(), 1);
    assert!(load_pending(&conn, "alive599").unwrap().is_some());
    assert!(load_pending(&conn, "expired601").unwrap().is_none());
}

#[test]
fn refactors_db_lives_inside_data_dir_and_coexists_with_graph_db() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let conn = open_pending(root).unwrap();
    save_pending(&conn, &sample("coexist", now())).unwrap();
    drop(conn);

    let graph_db = codegraph_graph::sqlite_store::db_path(root);
    let _store = codegraph_graph::sqlite_store::SqliteGraphStore::open(root).unwrap();
    let pending_db = codegraph_graph::refactor::pending::pending_db_path(root);
    assert_eq!(
        pending_db,
        root.join(".code-review-graph").join("refactors.db")
    );
    assert!(pending_db.is_file());
    assert!(graph_db.is_file());
    assert_ne!(pending_db, graph_db);

    let conn = open_pending(root).unwrap();
    assert_eq!(
        load_pending(&conn, "coexist").unwrap().unwrap().id,
        "coexist"
    );
}
