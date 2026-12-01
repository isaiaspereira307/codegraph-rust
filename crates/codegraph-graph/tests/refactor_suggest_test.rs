// ABOUTME: Tests for community-driven refactoring suggestions.
// ABOUTME: Mirrors test_suggest_refactorings cases from code-review-graph.

use codegraph_graph::refactor::suggest_refactorings;
use rusqlite::Connection;
use tempfile::TempDir;

struct Db {
    _dir: TempDir,
    conn: Connection,
    root: std::path::PathBuf,
}

impl Db {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("graph.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE nodes (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                qualified_name TEXT NOT NULL UNIQUE,
                file_path TEXT NOT NULL,
                line_start INTEGER,
                line_end INTEGER,
                is_test INTEGER DEFAULT 0,
                language TEXT,
                parent_name TEXT,
                params TEXT,
                return_type TEXT,
                extra TEXT DEFAULT '{}',
                community_id INTEGER,
                updated_at INTEGER DEFAULT 0
            );
            CREATE TABLE edges (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL,
                source_qualified TEXT NOT NULL,
                target_qualified TEXT NOT NULL,
                file_path TEXT NOT NULL DEFAULT '',
                line INTEGER DEFAULT 0,
                extra TEXT DEFAULT '{}',
                updated_at INTEGER DEFAULT 0
            );
            CREATE TABLE communities (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT,
                member_count INTEGER,
                cohesion REAL,
                updated_at INTEGER DEFAULT 0
            );",
        )
        .unwrap();
        let root = dir.path().to_path_buf();
        Self {
            _dir: dir,
            conn,
            root,
        }
    }

    fn path(&self, rel: &str) -> String {
        self.root.join(rel).to_string_lossy().replace('\\', "/")
    }

    fn node_fn(&self, name: &str, qn: &str, file: &str, community_id: Option<i64>) {
        self.conn
            .execute(
                "INSERT INTO nodes (kind,name,qualified_name,file_path,line_start,line_end,is_test,language,extra,community_id,updated_at) \
                 VALUES ('Function',?1,?2,?3,1,10,0,'python','{}',?4,0)",
                rusqlite::params![name, qn, file, community_id],
            )
            .unwrap();
    }
}

#[test]
fn test_suggest_refactorings() {
    let db = Db::new();
    let lib = db.path("lib.py");
    db.node_fn("orphan_func", &format!("{lib}::orphan_func"), &lib, None);
    let s = suggest_refactorings(&db.conn, &db.root).unwrap();
    assert!(!s.is_empty());
    assert!(s.iter().any(|x| x.kind == "remove"));
}

#[test]
fn test_suggestion_structure() {
    let db = Db::new();
    let lib = db.path("lib.py");
    db.node_fn("orphan_func", &format!("{lib}::orphan_func"), &lib, None);
    let s = suggest_refactorings(&db.conn, &db.root).unwrap();
    for x in &s {
        assert!(!x.kind.is_empty());
        assert!(!x.description.is_empty());
        assert!(!x.symbols.is_empty());
        assert!(!x.rationale.is_empty());
        assert!(x.kind == "move" || x.kind == "remove");
    }
}

#[test]
fn no_communities_gives_only_remove_suggestions() {
    let db = Db::new();
    let lib = db.path("lib.py");
    db.node_fn("orphan_func", &format!("{lib}::orphan_func"), &lib, None);
    let s = suggest_refactorings(&db.conn, &db.root).unwrap();
    assert!(s.iter().all(|x| x.kind == "remove"));
}
