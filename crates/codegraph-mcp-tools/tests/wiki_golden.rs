// ABOUTME: Checks community pages against golden files written by code-review-graph's generate_wiki.
// ABOUTME: Both sides read the visualize fixture graph.db; regenerate with scripts/parity/wiki/crg_golden.py.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_mcp_tools::wiki::{community_page, generate_wiki, slugify};
use std::collections::{BTreeMap, HashSet};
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

fn fixture_query() -> (tempfile::TempDir, GraphQuery) {
    let graph_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../codegraph-graph");
    let dir = tempfile::tempdir().unwrap();
    let db_dir = dir.path().join(".code-review-graph");
    std::fs::create_dir_all(&db_dir).unwrap();
    std::fs::copy(
        graph_dir.join("tests/fixtures/visualize/graph.db"),
        db_dir.join("graph.db"),
    )
    .unwrap();
    let query = GraphQuery::new(SqliteGraphStore::open(dir.path()).unwrap());
    (dir, query)
}

fn read_tree(dir: &std::path::Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn generate_wiki_matches_crg_tree() {
    let golden_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wiki");
    let (_dir, query) = fixture_query();
    let out = tempfile::tempdir().unwrap();
    let wiki = out.path().join("wiki");

    let first = generate_wiki(&query, &wiki, false).await.unwrap();
    assert_eq!(read_tree(&wiki), read_tree(&golden_dir));
    assert_eq!(
        (
            first.pages_generated,
            first.pages_updated,
            first.pages_unchanged
        ),
        (13, 0, 0)
    );

    let second = generate_wiki(&query, &wiki, false).await.unwrap();
    assert_eq!(
        (
            second.pages_generated,
            second.pages_updated,
            second.pages_unchanged
        ),
        (0, 0, 13)
    );

    // CRG counts a forced index rewrite as generated even when the file existed.
    let forced = generate_wiki(&query, &wiki, true).await.unwrap();
    assert_eq!(
        (
            forced.pages_generated,
            forced.pages_updated,
            forced.pages_unchanged
        ),
        (1, 12, 0)
    );
    assert_eq!(read_tree(&wiki), read_tree(&golden_dir));
}

fn add_community(query: &GraphQuery, name: &str) {
    query
        .store()
        .with_conn_blocking(|conn| {
            conn.execute(
                "INSERT INTO communities (name, level, cohesion, size, dominant_language, description) \
                 VALUES (?1, 0, 0.5, 3, 'python', '')",
                [name],
            )?;
            Ok(())
        })
        .unwrap();
}

fn empty_query() -> (tempfile::TempDir, GraphQuery) {
    let dir = tempfile::tempdir().unwrap();
    let query = GraphQuery::new(SqliteGraphStore::open(dir.path()).unwrap());
    (dir, query)
}

#[tokio::test]
async fn slug_collisions_get_suffixes() {
    let (_dir, query) = empty_query();
    add_community(&query, "Data Processing");
    add_community(&query, "data processing");
    let out = tempfile::tempdir().unwrap();
    let report = generate_wiki(&query, out.path(), false).await.unwrap();
    assert_eq!(report.pages_generated, 3);
    let tree = read_tree(out.path());
    let names: Vec<&str> = tree.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["data-processing-2.md", "data-processing.md", "index.md"]
    );
    assert!(tree["index.md"].contains("[data-processing-2.md](data-processing-2.md)"));
}

#[tokio::test]
async fn empty_graph_writes_index_only() {
    let (_dir, query) = empty_query();
    let out = tempfile::tempdir().unwrap();
    let report = generate_wiki(&query, &out.path().join("nested/wiki"), false)
        .await
        .unwrap();
    assert_eq!(report.pages_generated, 1);
    let tree = read_tree(&out.path().join("nested/wiki"));
    assert_eq!(tree.len(), 1);
    let expected = "# Code Wiki\n\nAuto-generated documentation from the code knowledge graph \
        community structure.\n\n**Total communities**: 0\n\n## Communities\n\n\
        | Community | Size | Link |\n|-----------|------|------|\n";
    assert_eq!(tree["index.md"], expected);
}

#[tokio::test]
async fn community_without_flows() {
    let (_dir, query) = empty_query();
    add_community(&query, "lonely");
    let out = tempfile::tempdir().unwrap();
    generate_wiki(&query, out.path(), false).await.unwrap();
    let page = std::fs::read_to_string(out.path().join("lonely.md")).unwrap();
    assert!(page.contains("No members found."), "{page}");
    assert!(
        page.contains("No execution flows pass through this community."),
        "{page}"
    );
    assert!(
        page.contains("No cross-community dependencies detected."),
        "{page}"
    );
}
