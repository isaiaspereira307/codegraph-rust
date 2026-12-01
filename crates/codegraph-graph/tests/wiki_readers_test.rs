// ABOUTME: Checks the wiki readers (flow members, edge targets/sources) against direct SQL on the fixture.
// ABOUTME: The readers must keep code-review-graph's batch order: ORDER BY qualified name, id.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use std::collections::HashSet;
use std::path::PathBuf;

fn open_fixture() -> (tempfile::TempDir, GraphQuery, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let db_dir = dir.path().join(".code-review-graph");
    std::fs::create_dir_all(&db_dir).unwrap();
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/visualize/graph.db");
    std::fs::copy(src, db_dir.join("graph.db")).unwrap();
    let conn = rusqlite::Connection::open(db_dir.join("graph.db")).unwrap();
    let store = SqliteGraphStore::open(dir.path()).unwrap();
    (dir, GraphQuery::new(store), conn)
}

fn all_qns(conn: &rusqlite::Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT qualified_name FROM nodes ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn outgoing_and_incoming_follow_edge_order() {
    let (_dir, query, conn) = open_fixture();
    let qns = all_qns(&conn);
    assert!(qns.len() > 10);
    let expect = |col_in: &str, col_out: &str| -> Vec<String> {
        let mut out = Vec::new();
        for batch in qns.chunks(450) {
            let marks = vec!["?"; batch.len()].join(",");
            let sql = format!(
                "SELECT {col_out} FROM edges WHERE {col_in} IN ({marks}) ORDER BY {col_in}, id"
            );
            let mut stmt = conn.prepare(&sql).unwrap();
            let rows = stmt
                .query_map(rusqlite::params_from_iter(batch.iter()), |r| {
                    r.get::<_, String>(0)
                })
                .unwrap();
            out.extend(rows.map(Result::unwrap));
        }
        out
    };
    let outgoing = query.outgoing_targets(&qns).await.unwrap();
    let incoming = query.incoming_sources(&qns).await.unwrap();
    assert!(!outgoing.is_empty() && !incoming.is_empty());
    assert_eq!(outgoing, expect("source_qualified", "target_qualified"));
    assert_eq!(incoming, expect("target_qualified", "source_qualified"));
    assert!(query.outgoing_targets(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn flow_qualified_names_lists_flow_members() {
    let (_dir, query, conn) = open_fixture();
    let flow_id: i64 = conn
        .query_row("SELECT flow_id FROM flow_memberships LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT n.qualified_name FROM flow_memberships fm JOIN nodes n ON fm.node_id = n.id \
             WHERE fm.flow_id = ?1",
        )
        .unwrap();
    let expect: HashSet<String> = stmt
        .query_map([flow_id], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!expect.is_empty());
    assert_eq!(query.flow_qualified_names(flow_id).await.unwrap(), expect);
    assert!(query.flow_qualified_names(-1).await.unwrap().is_empty());
}
