// ABOUTME: Renders the interactive HTML page for `codegraph visualize`, a port of code-review-graph's generate_html.
// ABOUTME: Embeds the CRG templates and D3 build, escapes the payload and optionally writes a data sidecar.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::visualize::{
    NeighbourhoodSpec, RenderMode, SeedReport, VisualizeError, aggregate_community, aggregate_file,
    export_graph_data, has_community_data, resolve_auto_mode, seed_report,
};
use std::path::{Path, PathBuf};

mod cli;
mod serve;

pub use cli::{VisualizeArgs, run};
pub use serve::{serve, serve_on, serve_page_on};

const FULL_TEMPLATE: &str = include_str!("../../assets/visualize/full.html");
const AGGREGATED_TEMPLATE: &str = include_str!("../../assets/visualize/aggregated.html");
const D3_BYTES: &[u8] = include_bytes!("../../assets/visualize/d3.v7.min.js");

const D3_LOCAL_FILENAME: &str = "d3.v7.min.js";
/// Pinned to the bundled build: `d3js.org/d3.v7.min.js` follows the latest 7.x release, so its
/// bytes (and SRI hash) change under the page.
const D3_CDN_URL: &str = "https://cdn.jsdelivr.net/npm/d3@7.9.0/dist/d3.min.js";
const D3_SRI_HASH: &str = "sha384-CjloA8y00+1SDAUkjs099PVfnY2KmDC2BZnws9kh8D/lX1s46w6EPhpXdqMfjK6i";
const SIDECAR_GLOBAL: &str = "window.__CRG_GRAPH_DATA__";
/// Above this many nodes an unseeded page is slow enough to deserve a warning.
const SLOW_GRAPH_NODES: usize = 50_000;

/// What to draw and how.
#[derive(Debug, Clone)]
pub struct VisualizeOptions {
    pub mode: RenderMode,
    pub spec: NeighbourhoodSpec,
    /// Write the payload to `<name>.data.js` instead of inlining it.
    pub sidecar: bool,
    pub max_full_nodes: usize,
    pub max_full_edges: usize,
}

/// What `render_html` produced.
#[derive(Debug, Clone)]
pub struct VisualizeOutcome {
    pub html_path: PathBuf,
    pub effective_mode: RenderMode,
    /// Seed summary; `None` when no seed was given.
    pub report: Option<SeedReport>,
    pub sidecar_path: Option<PathBuf>,
}

fn store_error(err: impl std::fmt::Display) -> VisualizeError {
    VisualizeError::Store(anyhow::anyhow!("{err}"))
}

/// An I/O failure that names the path it happened on (`cannot write <path>: <os error>`).
fn io_error(action: &str, path: &Path, err: std::io::Error) -> VisualizeError {
    store_error(format!("cannot {action} {}: {err}", path.display()))
}

fn mode_name(mode: RenderMode) -> &'static str {
    match mode {
        RenderMode::Auto => "auto",
        RenderMode::Full => "full",
        RenderMode::Community => "community",
        RenderMode::File => "file",
    }
}

/// The local copy carries no `integrity`: browsers cannot check SRI on a `file://` page (the
/// request is not CORS-enabled) and block the script, which left the page blank. The copy is
/// written by `render_html` itself; only the CDN fallback needs the hash.
fn d3_script_tags() -> String {
    let local = format!(r#"<script src="{D3_LOCAL_FILENAME}"></script>"#);
    let cdn = format!(
        r#"<script src="{D3_CDN_URL}" integrity="{D3_SRI_HASH}" crossorigin="anonymous"><\/script>"#
    );
    format!("{local}\n<script>window.d3 || document.write('{cdn}');</script>")
}

/// `<stem>.data.js` when the output stem is a plain name, else `graph.data.js`.
fn sidecar_name(output: &Path) -> String {
    let stem = output.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let safe = (1..=64).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    format!("{}.data.js", if safe { stem } else { "graph" })
}

/// Writes the self-contained page (plus `d3.v7.min.js`, and the sidecar when asked) to `out`.
pub async fn render_html(
    query: &GraphQuery,
    out: &Path,
    opts: &VisualizeOptions,
) -> Result<VisualizeOutcome, VisualizeError> {
    let spec = opts.spec.validate()?;
    let seeded = spec.is_active();
    if seeded && !matches!(opts.mode, RenderMode::Auto | RenderMode::Full) {
        return Err(VisualizeError::InvalidArgs(format!(
            "mode={:?} aggregates the graph into bubbles, which is the opposite of a seeded \
             neighbourhood; use mode='full' (or drop the seed to draw the whole repository that way)",
            mode_name(opts.mode)
        )));
    }
    let data = export_graph_data(query, &spec).await?;
    let node_count = data["nodes"].as_array().map_or(0, Vec::len);
    let edge_count = data["edges"].as_array().map_or(0, Vec::len);
    if node_count > SLOW_GRAPH_NODES && !seeded {
        tracing::warn!(
            "Graph has {node_count} nodes - visualization may be slow. Consider seeding a \
             neighbourhood with --seed-symbol / --seed-file / --seed-flow."
        );
    }
    let report = seeded.then(|| seed_report(&data));

    let effective_mode = if seeded {
        RenderMode::Full
    } else if opts.mode == RenderMode::Auto {
        let mode = resolve_auto_mode(
            node_count,
            edge_count,
            opts.max_full_nodes,
            opts.max_full_edges,
            has_community_data(&data),
        );
        if mode != RenderMode::Full {
            tracing::info!(
                "auto mode: {node_count} nodes / {edge_count} edges exceeds full-render budget \
                 ({} nodes / {} edges) - using {} aggregation",
                opts.max_full_nodes,
                opts.max_full_edges,
                mode_name(mode)
            );
        }
        mode
    } else {
        opts.mode
    };

    let (payload, template) = match effective_mode {
        RenderMode::Community => (aggregate_community(&data), AGGREGATED_TEMPLATE),
        RenderMode::File => (aggregate_file(&data), AGGREGATED_TEMPLATE),
        _ => (data, FULL_TEMPLATE),
    };
    // Keep `</script>` in repo-derived strings from closing the tag early.
    let data_json = serde_json::to_string(&payload)
        .map_err(store_error)?
        .replace("</", "<\\/");

    let dir = out.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = dir.unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| io_error("create", dir, e))?;

    // Trusted tags go in BEFORE the graph data: a node named __D3_SCRIPTS__ must stay text.
    let html = template.replace("__D3_SCRIPTS__", &d3_script_tags());
    let (sidecar_tag, expr, sidecar_path) = if opts.sidecar {
        let name = sidecar_name(out);
        let path = dir.join(&name);
        std::fs::write(&path, format!("{SIDECAR_GLOBAL} = {data_json};\n"))
            .map_err(|e| io_error("write", &path, e))?;
        (
            format!(r#"<script src="{name}"></script>"#),
            SIDECAR_GLOBAL.to_string(),
            Some(path),
        )
    } else {
        (String::new(), data_json, None)
    };
    let html = html
        .replace("__SIDECAR_SCRIPT__", &sidecar_tag)
        .replace("__GRAPH_DATA__", &expr);
    std::fs::write(out, html).map_err(|e| io_error("write", out, e))?;
    if let Err(err) = std::fs::write(dir.join(D3_LOCAL_FILENAME), D3_BYTES) {
        tracing::warn!(
            "Could not write {D3_LOCAL_FILENAME} ({err}); page will use the CDN fallback."
        );
    }
    Ok(VisualizeOutcome {
        html_path: out.to_path_buf(),
        effective_mode,
        report,
        sidecar_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use codegraph_graph::sqlite_store::SqliteGraphStore;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    struct Fixture {
        dir: tempfile::TempDir,
        query: GraphQuery,
    }

    fn fixture(sql: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join(codegraph_graph::sqlite_store::DATA_DIR);
        std::fs::create_dir_all(&db_dir).unwrap();
        let src = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../codegraph-graph/tests/fixtures/visualize/graph.db"
        );
        std::fs::copy(src, db_dir.join("graph.db")).unwrap();
        if !sql.is_empty() {
            let conn = rusqlite::Connection::open(db_dir.join("graph.db")).unwrap();
            conn.execute_batch(sql).unwrap();
        }
        let query = GraphQuery::new(SqliteGraphStore::open(dir.path()).unwrap());
        Fixture { dir, query }
    }

    fn opts(mode: RenderMode) -> VisualizeOptions {
        VisualizeOptions {
            mode,
            spec: NeighbourhoodSpec::default(),
            sidecar: false,
            max_full_nodes: 3000,
            max_full_edges: 9000,
        }
    }

    fn extract_graph_data(html: &str) -> Value {
        let start = html.find("var graphData = ").unwrap() + "var graphData = ".len();
        let end = start + html[start..].find(";\n").unwrap();
        serde_json::from_str(&html[start..end]).unwrap()
    }

    #[tokio::test]
    async fn html_full_mode_embeds_payload_and_d3() {
        let fx = fixture("");
        let out = fx.dir.path().join("out/graph.html");
        let outcome = render_html(&fx.query, &out, &opts(RenderMode::Full))
            .await
            .unwrap();
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(html.contains("var graphData = {"));
        for p in ["__GRAPH_DATA__", "__D3_SCRIPTS__", "__SIDECAR_SCRIPT__"] {
            assert!(!html.contains(p), "{p} left in page");
        }
        assert_eq!(outcome.effective_mode, RenderMode::Full);
        assert!(outcome.report.is_none() && outcome.sidecar_path.is_none());
        let d3 = std::fs::read(out.parent().unwrap().join("d3.v7.min.js")).unwrap();
        assert_eq!(
            Sha256::digest(&d3)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "f2094bbf6141b359722c4fe454eb6c4b0f0e42cc10cc7af921fc158fceb86539"
        );
    }

    #[test]
    fn d3_local_tag_has_no_integrity_and_cdn_is_pinned() {
        let tags = d3_script_tags();
        assert!(
            tags.starts_with(r#"<script src="d3.v7.min.js"></script>"#),
            "{tags}"
        );
        assert!(
            tags.contains("cdn.jsdelivr.net/npm/d3@7.9.0/dist/d3.min.js"),
            "{tags}"
        );
        assert_eq!(tags.matches("integrity=").count(), 1, "{tags}");
    }

    #[tokio::test]
    async fn html_escapes_script_close_in_payload() {
        let fx = fixture(
            "update nodes set name = '</script><b>x' where id = (select min(id) from nodes)",
        );
        let out = fx.dir.path().join("graph.html");
        render_html(&fx.query, &out, &opts(RenderMode::Full))
            .await
            .unwrap();
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(!html.contains("</script><b>x"));
        assert!(html.contains("<\\/script><b>x"));
        let data = extract_graph_data(&html);
        assert!(data["nodes"].as_array().unwrap().iter().any(|n| {
            n["name"]
                .as_str()
                .is_some_and(|s| s.contains("/script><b>x"))
        }));
    }

    #[tokio::test]
    async fn html_placeholder_in_node_name_is_not_expanded() {
        let fx = fixture(
            "update nodes set name = '__D3_SCRIPTS__' where id = (select min(id) from nodes)",
        );
        let out = fx.dir.path().join("graph.html");
        render_html(&fx.query, &out, &opts(RenderMode::Full))
            .await
            .unwrap();
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(html.contains("__D3_SCRIPTS__"));
        assert_eq!(html.matches(r#"<script src="d3.v7.min.js""#).count(), 1);
    }

    #[tokio::test]
    async fn html_sidecar_writes_data_js() {
        let fx = fixture("");
        let out = fx.dir.path().join("graph.html");
        let mut o = opts(RenderMode::Full);
        o.sidecar = true;
        let outcome = render_html(&fx.query, &out, &o).await.unwrap();
        let side = outcome.sidecar_path.unwrap();
        assert_eq!(side, fx.dir.path().join("graph.data.js"));
        let js = std::fs::read_to_string(side).unwrap();
        assert!(js.starts_with("window.__CRG_GRAPH_DATA__ = "));
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(html.contains(r#"src="graph.data.js""#));
        assert!(!html.contains("__SIDECAR_SCRIPT__"));
    }

    #[tokio::test]
    async fn html_sidecar_unsafe_stem_falls_back_to_graph() {
        assert_eq!(sidecar_name(Path::new("/x/a b.html")), "graph.data.js");
        assert_eq!(
            sidecar_name(Path::new("/x/my-page.html")),
            "my-page.data.js"
        );
    }

    #[tokio::test]
    async fn html_auto_picks_community_over_budget() {
        let fx = fixture("");
        let out = fx.dir.path().join("graph.html");
        let mut o = opts(RenderMode::Auto);
        o.max_full_nodes = 1;
        let outcome = render_html(&fx.query, &out, &o).await.unwrap();
        assert_eq!(outcome.effective_mode, RenderMode::Community);
        assert!(
            std::fs::read_to_string(&out)
                .unwrap()
                .contains("community_details")
        );
    }

    #[tokio::test]
    async fn html_rejects_aggregate_mode_with_seed() {
        let fx = fixture("");
        let out = fx.dir.path().join("graph.html");
        let mut o = opts(RenderMode::Community);
        o.spec.seed_files = vec!["x".into()];
        let err = render_html(&fx.query, &out, &o).await.unwrap_err();
        assert!(matches!(err, VisualizeError::InvalidArgs(_)));
        assert!(
            err.to_string()
                .contains("aggregates the graph into bubbles")
        );
        assert!(!out.exists());
    }
}
