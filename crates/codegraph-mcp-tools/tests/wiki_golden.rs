// ABOUTME: Checks community pages against golden files written by code-review-graph's generate_wiki.
// ABOUTME: Both sides read the visualize fixture graph.db; regenerate with scripts/parity/wiki/crg_golden.py.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_mcp_tools::wiki::{community_page, slugify};
use std::collections::HashSet;
use std::path::PathBuf;

#[tokio::test]
async fn community_pages_match_crg() {
    let graph_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../codegraph-graph");
    let golden_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wiki");
    let dir = tempfile::tempdir().unwrap();
    let db_dir = dir.path().join(".code-review-graph");
    std::fs::create_dir_all(&db_dir).unwrap();
    std::fs::copy(
        graph_dir.join("tests/fixtures/visualize/graph.db"),
        db_dir.join("graph.db"),
    )
    .unwrap();
    let query = GraphQuery::new(SqliteGraphStore::open(dir.path()).unwrap());

    let communities = query.list_communities("size", 0).await.unwrap();
    assert_eq!(communities.len(), 12);
    let mut used = HashSet::new();
    for community in &communities {
        let slug = slugify(&community.name);
        assert!(
            used.insert(slug.clone()),
            "fixture has no slug collisions: {slug}"
        );
        let golden = std::fs::read_to_string(golden_dir.join(format!("{slug}.md"))).unwrap();
        let page = community_page(&query, community).await.unwrap();
        assert_eq!(page, golden, "page {slug}");
    }
}
