// ABOUTME: Tests for dead-code detection, ported from code-review-graph refactor tests.
// ABOUTME: Uses hand-built SQLite fixtures mirroring CRG node/edge shapes.

use codegraph_graph::refactor::{DeadSymbol, find_dead_code};
use rusqlite::Connection;
use std::path::Path;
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

    #[allow(clippy::too_many_arguments)]
    fn node(
        &self,
        kind: &str,
        name: &str,
        qualified_name: &str,
        file: &str,
        line_start: i64,
        language: Option<&str>,
        parent_name: Option<&str>,
        params: Option<&str>,
        return_type: Option<&str>,
        is_test: bool,
        extra: &str,
    ) {
        self.conn
            .execute(
                "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
                 language, parent_name, params, return_type, is_test, extra, updated_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0)",
                rusqlite::params![
                    kind,
                    name,
                    qualified_name,
                    file,
                    line_start,
                    line_start + 10,
                    language,
                    parent_name,
                    params,
                    return_type,
                    is_test as i64,
                    extra
                ],
            )
            .unwrap();
    }

    fn edge(&self, kind: &str, src: &str, tgt: &str, file: &str, line: i64, extra: &str) {
        self.conn
            .execute(
                "INSERT INTO edges (kind, source_qualified, target_qualified, file_path, line, extra, updated_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,0)",
                rusqlite::params![kind, src, tgt, file, line, extra],
            )
            .unwrap();
    }

    fn dead(&self, kind: Option<&str>, file_pattern: Option<&str>) -> Vec<DeadSymbol> {
        find_dead_code(&self.conn, &self.root, kind, file_pattern).unwrap()
    }
}

fn names(dead: &[DeadSymbol]) -> Vec<&str> {
    dead.iter().map(|d| d.name.as_str()).collect()
}

#[test]
fn test_find_dead_code() {
    let db = Db::new();
    let app = db.path("app.py");
    let test_app = db.path("test_app.py");
    db.node(
        "File",
        &app,
        &app,
        &app,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "used_func",
        &format!("{app}::used_func"),
        &app,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "dead_func",
        &format!("{app}::dead_func"),
        &app,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "main",
        &format!("{app}::main"),
        &app,
        50,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Test",
        "test_something",
        &format!("{test_app}::test_something"),
        &test_app,
        1,
        Some("python"),
        None,
        None,
        None,
        true,
        "{}",
    );
    db.node(
        "Function",
        "caller",
        &format!("{app}::caller"),
        &app,
        70,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{app}::caller"),
        &format!("{app}::used_func"),
        &app,
        75,
        "{}",
    );

    let dead = db.dead(None, None);
    assert!(names(&dead).contains(&"dead_func"));
}

#[test]
fn test_find_dead_code_response_fields() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "dead_func",
        &format!("{app}::dead_func"),
        &app,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    let entry = dead.iter().find(|d| d.name == "dead_func").unwrap();
    assert_eq!(entry.file_path, app);
    assert_eq!(entry.relative_path, "app.py");
    assert_eq!(entry.language.as_deref(), Some("python"));
    assert_eq!(entry.file, app);
}

#[test]
fn test_find_dead_code_relative_path_without_root() {
    let db = Db::new();
    let outside = "/outside/repo/app.py";
    db.node(
        "Function",
        "dead_func",
        &format!("{outside}::dead_func"),
        outside,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    let entry = dead.iter().find(|d| d.name == "dead_func").unwrap();
    assert_eq!(entry.relative_path, outside);
}

#[test]
fn test_find_dead_code_excludes_called() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "used_func",
        &format!("{app}::used_func"),
        &app,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "dead_func",
        &format!("{app}::dead_func"),
        &app,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "caller",
        &format!("{app}::caller"),
        &app,
        70,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{app}::caller"),
        &format!("{app}::used_func"),
        &app,
        75,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"used_func"));
}

#[test]
fn test_find_dead_code_excludes_entry_points() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "main",
        &format!("{app}::main"),
        &app,
        50,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"main"));
}

#[test]
fn test_find_dead_code_excludes_tests() {
    let db = Db::new();
    let test_app = db.path("test_app.py");
    db.node(
        "Test",
        "test_something",
        &format!("{test_app}::test_something"),
        &test_app,
        1,
        Some("python"),
        None,
        None,
        None,
        true,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"test_something"));
}

#[test]
fn test_find_dead_code_kind_filter() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "dead_func",
        &format!("{app}::dead_func"),
        &app,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(Some("Class"), None);
    assert!(dead.is_empty());
}

#[test]
fn test_find_dead_code_file_pattern() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "dead_func",
        &format!("{app}::dead_func"),
        &app,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, Some("nonexistent"));
    assert!(dead.is_empty());
}

#[test]
fn test_find_dead_code_excludes_dunder() {
    let db = Db::new();
    let app = db.path("app.py");
    db.node(
        "Function",
        "__init__",
        &format!("{app}::__init__"),
        &app,
        90,
        Some("python"),
        Some("MyClass"),
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"__init__"));
}

#[test]
fn test_find_dead_code_excludes_constructor() {
    let db = Db::new();
    let f = db.path("component.ts");
    db.node(
        "Function",
        "constructor",
        &format!("{f}::constructor"),
        &f,
        10,
        Some("typescript"),
        Some("MyComponent"),
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"constructor"));
}

#[test]
fn test_find_dead_code_excludes_angular_lifecycle() {
    let db = Db::new();
    let f = db.path("component.ts");
    db.node(
        "Function",
        "ngOnInit",
        &format!("{f}::ngOnInit"),
        &f,
        10,
        Some("typescript"),
        Some("MyComponent"),
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"ngOnInit"));
}

#[test]
fn test_find_dead_code_excludes_decorated_entry() {
    let db = Db::new();
    let f = db.path("app.py");
    db.node(
        "Function",
        "api_handler",
        &format!("{f}::api_handler"),
        &f,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        r#"{"decorators":["app.get"]}"#,
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"api_handler"));
}

#[test]
fn test_find_dead_code_excludes_type_referenced_class() {
    let db = Db::new();
    let f = db.path("models.py");
    db.node(
        "Class",
        "GoalCreate",
        &format!("{f}::GoalCreate"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "handler",
        &format!("{f}::handler"),
        &f,
        20,
        Some("python"),
        None,
        Some("body: GoalCreate"),
        None,
        false,
        "{}",
    );
    // handler calls something so it's not dead, but GoalCreate is referenced by type
    db.node(
        "Function",
        "caller",
        &format!("{f}::caller"),
        &f,
        40,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{f}::caller"),
        &format!("{f}::handler"),
        &f,
        41,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"GoalCreate"));
}

#[test]
fn test_find_dead_code_excludes_return_type_reference() {
    let db = Db::new();
    let f = db.path("models.py");
    db.node(
        "Class",
        "UserResponse",
        &format!("{f}::UserResponse"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "handler",
        &format!("{f}::handler"),
        &f,
        20,
        Some("python"),
        None,
        None,
        Some("UserResponse"),
        false,
        "{}",
    );
    db.node(
        "Function",
        "caller",
        &format!("{f}::caller"),
        &f,
        40,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{f}::caller"),
        &format!("{f}::handler"),
        &f,
        41,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"UserResponse"));
}

#[test]
fn test_find_dead_code_excludes_orm_model() {
    let db = Db::new();
    let f = db.path("models.py");
    db.node(
        "Class",
        "User",
        &format!("{f}::User"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge("INHERITS", &format!("{f}::User"), "Base", &f, 1, "{}");
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"User"));
}

#[test]
fn test_find_dead_code_excludes_pydantic_settings() {
    let db = Db::new();
    let f = db.path("config.py");
    db.node(
        "Class",
        "Settings",
        &format!("{f}::Settings"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "INHERITS",
        &format!("{f}::Settings"),
        "BaseSettings",
        &f,
        1,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"Settings"));
}

#[test]
fn test_find_dead_code_excludes_agent_tool() {
    let db = Db::new();
    let f = db.path("tools.py");
    db.node(
        "Function",
        "do_thing",
        &format!("{f}::do_thing"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        r#"{"decorators":["agent.tool_plain"]}"#,
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"do_thing"));
}

#[test]
fn test_find_dead_code_excludes_alembic_upgrade() {
    let db = Db::new();
    let f = db.path("migrations/001.py");
    db.node(
        "Function",
        "upgrade",
        &format!("{f}::upgrade"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"upgrade"));
}

#[test]
fn test_find_dead_code_excludes_mock_variables() {
    let db = Db::new();
    let f = db.path("tests/test_app.py");
    db.node(
        "Function",
        "mockService",
        &format!("{f}::mockService"),
        &f,
        1,
        Some("typescript"),
        None,
        None,
        None,
        true,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"mockService"));
}

#[test]
fn test_find_dead_code_excludes_angular_decorated_class() {
    let db = Db::new();
    let f = db.path("src/app/clipboard.component.ts");
    db.node(
        "Class",
        "ClipboardButtonComponent",
        &format!("{f}::ClipboardButtonComponent"),
        &f,
        5,
        Some("typescript"),
        None,
        None,
        None,
        false,
        r#"{"decorators":["Component({selector: 'app-clipboard'})"]}"#,
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"ClipboardButtonComponent"));
}

#[test]
fn test_find_dead_code_excludes_property() {
    let db = Db::new();
    let f = db.path("deps.py");
    db.node(
        "Function",
        "db",
        &format!("{f}::db"),
        &f,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        r#"{"decorators":["property"]}"#,
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"db"));
}

#[test]
fn file_pattern_keeps_like_wildcards() {
    let db = Db::new();
    let ab = db.path("src/a_b.py");
    let axb = db.path("src/axb.py");
    db.node(
        "Function",
        "f_ab",
        &format!("{ab}::f_ab"),
        &ab,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "f_axb",
        &format!("{axb}::f_axb"),
        &axb,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, Some("a_b"));
    assert_eq!(names(&dead), vec!["f_ab", "f_axb"]);
}

#[test]
fn malformed_extra_and_string_decorators_do_not_fail() {
    let db = Db::new();
    let f = db.path("app.py");
    db.node(
        "Function",
        "prop",
        &format!("{f}::prop"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        r#"{"decorators":"property"}"#,
    );
    db.node(
        "Function",
        "plain",
        &format!("{f}::plain"),
        &f,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "not json",
    );
    let dead = db.dead(None, None);
    assert_eq!(names(&dead), vec!["plain"]);
}

#[test]
fn checkout_under_tests_dir_is_not_test_code() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("tests").join("repo");
    std::fs::create_dir_all(root.join("src")).unwrap();
    let db_path = root.join("graph.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE nodes (id INTEGER PRIMARY KEY, kind TEXT, name TEXT, qualified_name TEXT UNIQUE, file_path TEXT, line_start INTEGER, line_end INTEGER, is_test INTEGER, language TEXT, parent_name TEXT, params TEXT, return_type TEXT, extra TEXT, community_id INTEGER, updated_at INTEGER);
         CREATE TABLE edges (id INTEGER PRIMARY KEY, kind TEXT, source_qualified TEXT, target_qualified TEXT, file_path TEXT, line INTEGER, extra TEXT, updated_at INTEGER);
         CREATE TABLE communities (id INTEGER PRIMARY KEY, name TEXT, kind TEXT, member_count INTEGER, cohesion REAL, updated_at INTEGER);",
    ).unwrap();
    let app = root.join("src/app.py").to_string_lossy().replace('\\', "/");
    conn.execute(
        "INSERT INTO nodes (kind,name,qualified_name,file_path,line_start,line_end,is_test,language,parent_name,params,return_type,extra,updated_at) VALUES ('Function','orphan',?1,?2,1,10,0,'python',NULL,NULL,NULL,'{}',0)",
        rusqlite::params![format!("{app}::orphan"), app],
    ).unwrap();
    let dead = find_dead_code(&conn, &root, None, None).unwrap();
    assert_eq!(names(&dead), vec!["orphan"]);
}

#[test]
fn test_find_dead_code_excludes_subclassed_class() {
    let db = Db::new();
    let f = db.path("connectors.py");
    db.node(
        "Class",
        "BaseConnector",
        &format!("{f}::BaseConnector"),
        &f,
        5,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Class",
        "GarminConnector",
        &format!("{f}::GarminConnector"),
        &f,
        60,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "INHERITS",
        &format!("{f}::GarminConnector"),
        "BaseConnector",
        &f,
        60,
        "{}",
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"BaseConnector"));
}

#[test]
fn test_find_dead_code_bare_calls_use_js_family_without_apex() {
    let db = Db::new();
    let js = db.path("shared.js");
    let ts = db.path("caller.ts");
    let apex = db.path("Caller.cls");
    db.node(
        "Function",
        "usedFromTs",
        &format!("{js}::usedFromTs"),
        &js,
        1,
        Some("javascript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "apexOnlyCollision",
        &format!("{js}::apexOnlyCollision"),
        &js,
        10,
        Some("javascript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "tsCaller",
        &format!("{ts}::tsCaller"),
        &ts,
        1,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "apexCaller",
        &format!("{apex}::apexCaller"),
        &apex,
        1,
        Some("apex"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{ts}::tsCaller"),
        "usedFromTs",
        &ts,
        3,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{apex}::apexCaller"),
        "apexOnlyCollision",
        &apex,
        3,
        "{}",
    );
    let dead = db.dead(None, None);
    let n = names(&dead);
    assert!(!n.contains(&"usedFromTs"));
    assert!(n.contains(&"apexOnlyCollision"));
}

#[test]
fn test_find_dead_code_bare_inheritance_uses_js_family_without_apex() {
    let db = Db::new();
    let js = db.path("base.js");
    let ts = db.path("child.ts");
    let apex = db.path("Child.cls");
    db.node(
        "Class",
        "UsedJsBase",
        &format!("{js}::UsedJsBase"),
        &js,
        1,
        Some("javascript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Class",
        "ApexOnlyBase",
        &format!("{js}::ApexOnlyBase"),
        &js,
        10,
        Some("javascript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Class",
        "TsChild",
        &format!("{ts}::TsChild"),
        &ts,
        1,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Class",
        "ApexChild",
        &format!("{apex}::ApexChild"),
        &apex,
        1,
        Some("apex"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "INHERITS",
        &format!("{ts}::TsChild"),
        "UsedJsBase",
        &ts,
        1,
        "{}",
    );
    db.edge(
        "INHERITS",
        &format!("{apex}::ApexChild"),
        "ApexOnlyBase",
        &apex,
        1,
        "{}",
    );
    let dead = db.dead(None, None);
    let n = names(&dead);
    assert!(!n.contains(&"UsedJsBase"));
    assert!(n.contains(&"ApexOnlyBase"));
}

#[test]
fn test_find_dead_code_bare_name_not_tricked_by_unrelated_caller() {
    let db = Db::new();
    let routes = db.path("api/routes.py");
    let tasks = db.path("worker/tasks.py");
    let main = db.path("main.py");
    db.node(
        "Function",
        "processor",
        &format!("{routes}::processor"),
        &routes,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "processor",
        &format!("{tasks}::processor"),
        &tasks,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "start",
        &format!("{main}::start"),
        &main,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge("IMPORTS_FROM", &main, &routes, &main, 1, "{}");
    db.edge(
        "CALLS",
        &format!("{main}::start"),
        "processor",
        &main,
        10,
        "{}",
    );
    let dead = db.dead(None, None);
    let qns: Vec<&str> = dead.iter().map(|d| d.qualified_name.as_str()).collect();
    assert!(!qns.contains(&format!("{routes}::processor").as_str()));
    assert!(qns.contains(&format!("{tasks}::processor").as_str()));
}

#[test]
fn test_find_dead_code_with_references() {
    let db = Db::new();
    let f = db.path("handlers.ts");
    db.node(
        "Function",
        "handleCreate",
        &format!("{f}::handleCreate"),
        &f,
        10,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "calledFunc",
        &format!("{f}::calledFunc"),
        &f,
        30,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "deadFunc",
        &format!("{f}::deadFunc"),
        &f,
        50,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "dispatch",
        &format!("{f}::dispatch"),
        &f,
        70,
        Some("typescript"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge(
        "REFERENCES",
        &format!("{f}::dispatch"),
        &format!("{f}::handleCreate"),
        &f,
        75,
        "{}",
    );
    db.edge(
        "CALLS",
        &format!("{f}::dispatch"),
        &format!("{f}::calledFunc"),
        &f,
        76,
        "{}",
    );
    let dead = db.dead(None, None);
    let n = names(&dead);
    assert!(!n.contains(&"handleCreate"));
    assert!(!n.contains(&"calledFunc"));
    assert!(n.contains(&"deadFunc"));
}

#[test]
fn test_find_dead_code_with_tested_by() {
    let db = Db::new();
    let prod = db.path("calc.py");
    let spec = db.path("spec.py");
    db.node(
        "Function",
        "combine",
        &format!("{prod}::combine"),
        &prod,
        10,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "orphan",
        &format!("{prod}::orphan"),
        &prod,
        30,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Test",
        "verify_combine_behaviour",
        &format!("{spec}::verify_combine_behaviour"),
        &spec,
        5,
        Some("python"),
        None,
        None,
        None,
        true,
        "{}",
    );
    db.edge(
        "TESTED_BY",
        &format!("{prod}::combine"),
        &format!("{spec}::verify_combine_behaviour"),
        &spec,
        6,
        "{}",
    );
    let dead = db.dead(None, None);
    let n = names(&dead);
    assert!(!n.contains(&"combine"));
    assert!(n.contains(&"orphan"));
}

#[test]
fn test_override_is_not_dead_code() {
    let db = Db::new();
    let f = db.path("Widget.java");
    db.node(
        "Function",
        "hashCode",
        &format!("{f}::hashCode"),
        &f,
        16,
        Some("java"),
        Some("Widget"),
        None,
        None,
        false,
        r#"{"decorators":["Override"]}"#,
    );
    db.node(
        "Function",
        "equals",
        &format!("{f}::equals"),
        &f,
        19,
        Some("java"),
        Some("Widget"),
        None,
        None,
        false,
        r#"{"decorators":["Override"]}"#,
    );
    db.node(
        "Function",
        "unusedHelper",
        &format!("{f}::unusedHelper"),
        &f,
        30,
        Some("java"),
        Some("Widget"),
        None,
        None,
        false,
        "{}",
    );
    let dead = db.dead(None, None);
    let n = names(&dead);
    assert!(!n.contains(&"hashCode"));
    assert!(!n.contains(&"equals"));
    assert!(n.contains(&"unusedHelper"));
}

#[test]
fn test_junit_lifecycle_outside_a_test_file_is_not_dead_code() {
    let db = Db::new();
    let f = db.path("AbstractWidgetHarness.java");
    db.node(
        "Function",
        "prepareFixture",
        &format!("{f}::prepareFixture"),
        &f,
        9,
        Some("java"),
        Some("AbstractWidgetHarness"),
        None,
        None,
        false,
        r#"{"decorators":["BeforeEach"]}"#,
    );
    let dead = db.dead(None, None);
    assert!(!names(&dead).contains(&"prepareFixture"));
}

#[test]
fn non_ascii_class_names_do_not_panic_and_fold_like_sqlite() {
    let db = Db::new();
    let f = db.path("mod.py");
    db.node(
        "Class",
        "Οσ",
        &format!("{f}::Οσ"),
        &f,
        1,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Class",
        "Ação",
        &format!("{f}::Ação"),
        &f,
        20,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.node(
        "Function",
        "caller",
        &format!("{f}::caller"),
        &f,
        40,
        Some("python"),
        None,
        None,
        None,
        false,
        "{}",
    );
    db.edge("CALLS", &format!("{f}::caller"), "Οσ.run", &f, 41, "{}");
    db.edge("CALLS", &format!("{f}::caller"), "AÇÃO.x", &f, 42, "{}");
    let dead = db.dead(Some("Class"), None);
    assert_eq!(names(&dead), vec!["Ação"]);
}
