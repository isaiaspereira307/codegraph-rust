// ABOUTME: The `codegraph visualize` command line: flags, their checks, the export dispatch and messages.
// ABOUTME: Port of code-review-graph's cli.py visualize handling (_check_visualize_flags, _describe_visualization).

use super::serve::{SERVE_PORT, serve};
use super::{VisualizeOptions, render_html};
use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::visualize::{
    NeighbourhoodSpec, RenderMode, SeedReport, VisualizeError, export_cypher, export_graphml,
    export_json, export_obsidian,
};
use std::path::{Path, PathBuf};

const SEED_CHANGED_DEFAULT_BASE: &str = "HEAD~1";
const EXIT_USAGE: i32 = 2;
const EXIT_FAILED: i32 = 1;

/// Flags of `codegraph visualize`, the same as `code-review-graph visualize`.
#[derive(clap::Args, Debug, Clone)]
pub struct VisualizeArgs {
    /// Repository root (default: current directory)
    #[arg(value_name = "PATH", conflicts_with = "repo")]
    pub path: Option<PathBuf>,
    /// Repository root (default: current directory)
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Rendering mode: auto (default), full, community, or file
    #[arg(long, default_value = "auto", value_parser = ["auto", "full", "community", "file"])]
    pub mode: String,
    /// Start a local HTTP server to view the visualisation (localhost:8765)
    #[arg(long)]
    pub serve: bool,
    /// Seed from a symbol (qualified name, 'file.py::name', or a bare name). Repeatable.
    #[arg(long, value_name = "SYMBOL")]
    pub seed_symbol: Vec<String>,
    /// Seed from a file and its symbols; glob patterns allowed. Repeatable.
    #[arg(long, value_name = "PATH")]
    pub seed_file: Vec<String>,
    /// Seed from the files changed against --seed-changed-base, plus untracked files
    #[arg(long)]
    pub seed_changed: bool,
    /// Git ref --seed-changed diffs against (default: HEAD~1)
    #[arg(long, value_name = "REF")]
    pub seed_changed_base: Option<String>,
    /// Seed from an execution flow (name or id)
    #[arg(long, value_name = "FLOW")]
    pub seed_flow: Option<String>,
    /// Start symbol of a shortest-path query
    #[arg(long, value_name = "SYMBOL")]
    pub path_from: Option<String>,
    /// End symbol of a shortest-path query; the path through CALLS, IMPORTS_FROM and INHERITS
    /// is highlighted
    #[arg(long, value_name = "SYMBOL")]
    pub path_to: Option<String>,
    /// Hops of context to include around the seed (default: 2)
    #[arg(long, value_name = "K", allow_negative_numbers = true)]
    pub depth: Option<i64>,
    /// Hops drawn before expanding on click (default: 1)
    #[arg(long, value_name = "K", allow_negative_numbers = true)]
    pub render_depth: Option<i64>,
    /// Hard cap on payload nodes; the outermost hop is trimmed first, then the seed set
    /// (default: 1500)
    #[arg(long, value_name = "N", allow_negative_numbers = true)]
    pub max_nodes: Option<i64>,
    /// Write the payload to graph.data.js next to the page instead of inlining it
    #[arg(long)]
    pub sidecar: bool,
    /// Export format (default: html)
    #[arg(
        long,
        default_value = "html",
        value_parser = ["html", "json", "graphml", "cypher", "obsidian", "svg"]
    )]
    pub format: String,
    /// Graph data directory: reads <dir>/graph.db and writes the page and exports there
    /// (default: <repo>/.codegraph)
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Write the HTML page to this file instead of <data-dir>/graph.html; d3.v7.min.js (and
    /// the --sidecar file) go next to it. Only for --format html
    #[arg(long, short = 'o', value_name = "FILE")]
    pub output: Option<PathBuf>,
}

/// A `visualize: <message>` failure and its exit code.
struct Failure {
    code: i32,
    message: String,
}

fn usage(message: impl Into<String>) -> Failure {
    Failure {
        code: EXIT_USAGE,
        message: message.into(),
    }
}

fn failed(message: impl Into<String>) -> Failure {
    Failure {
        code: EXIT_FAILED,
        message: message.into(),
    }
}

impl From<VisualizeError> for Failure {
    fn from(err: VisualizeError) -> Self {
        match err {
            VisualizeError::Store(_) => failed(err.to_string()),
            VisualizeError::SeedResolution(_) | VisualizeError::InvalidArgs(_) => {
                usage(err.to_string())
            }
        }
    }
}

/// CRG: `args.seed_changed_base or "HEAD~1"` (empty counts as unset).
fn seed_base(base: Option<&str>) -> &str {
    base.filter(|b| !b.is_empty())
        .unwrap_or(SEED_CHANGED_DEFAULT_BASE)
}

/// Python truthiness of an optional string flag.
fn given(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|v| !v.is_empty())
}

/// Port of `_is_seeded`.
fn is_seeded(args: &VisualizeArgs) -> bool {
    !args.seed_symbol.is_empty()
        || !args.seed_file.is_empty()
        || args.seed_changed
        || given(&args.seed_flow)
        || given(&args.path_from)
        || given(&args.path_to)
}

/// Port of `_check_visualize_flags`: flag pairs that cannot mean anything, rejected before
/// the graph is opened.
fn check_flags(args: &VisualizeArgs) -> Result<(), Failure> {
    let fmt = args.format.as_str();
    let seeded = is_seeded(args);
    let tuning = [
        ("--depth", args.depth.is_some()),
        ("--render-depth", args.render_depth.is_some()),
        ("--max-nodes", args.max_nodes.is_some()),
    ]
    .into_iter()
    .find_map(|(flag, set)| set.then_some(flag));
    if args.seed_changed_base.is_some() && !args.seed_changed {
        return Err(usage("--seed-changed-base requires --seed-changed"));
    }
    if fmt != "html" {
        if seeded {
            return Err(usage(format!(
                "the seed flags build an interactive page and have no effect on --format \
                 {fmt}; drop the seed or use --format html"
            )));
        }
        if let Some(flag) = tuning {
            return Err(usage(format!("{flag} has no effect on --format {fmt}")));
        }
        if args.sidecar {
            return Err(usage(format!("--sidecar has no effect on --format {fmt}")));
        }
        if args.output.is_some() {
            return Err(usage(format!(
                "--output only applies to --format html; --format {fmt} writes to --data-dir"
            )));
        }
    }
    if let Some(flag) = tuning
        && !seeded
    {
        return Err(usage(format!(
            "{flag} only applies to a seeded view; add --seed-symbol, --seed-file, \
             --seed-changed, --seed-flow or --path-from/--path-to"
        )));
    }
    if seeded && !matches!(args.mode.as_str(), "auto" | "full") {
        return Err(usage(format!(
            "--mode {} aggregates the graph into bubbles, which is the opposite of a seeded \
             neighbourhood; use --mode full or drop the seed",
            args.mode
        )));
    }
    Ok(())
}

/// `NeighbourhoodSpec::validate` in the CRG's order, including the negative checks a
/// `usize` spec cannot express.
fn build_spec(args: &VisualizeArgs, seed_files: Vec<String>) -> Result<NeighbourhoodSpec, Failure> {
    if args.path_from.is_none() != args.path_to.is_none() {
        return Err(usage("--path-from and --path-to must be given together"));
    }
    let depth = args
        .depth
        .unwrap_or(codegraph_graph::visualize::DEFAULT_DEPTH as i64);
    if depth < 0 {
        return Err(usage(format!("depth must be >= 0, got {depth}")));
    }
    if let Some(render_depth) = args.render_depth {
        if render_depth < 0 {
            return Err(usage(format!(
                "render-depth must be >= 0, got {render_depth}"
            )));
        }
        if render_depth > depth {
            return Err(usage(format!(
                "render-depth {render_depth} exceeds depth {depth}; the payload stops at hop {depth}"
            )));
        }
    }
    let max_nodes = args
        .max_nodes
        .unwrap_or(codegraph_graph::visualize::DEFAULT_MAX_NODES as i64);
    if max_nodes < 1 {
        return Err(usage(format!("max-nodes must be >= 1, got {max_nodes}")));
    }
    let to_usize = |n: i64| usize::try_from(n).unwrap_or(usize::MAX);
    let spec = NeighbourhoodSpec {
        seed_symbols: args.seed_symbol.clone(),
        seed_files,
        seed_flow: args.seed_flow.clone(),
        path_from: args.path_from.clone(),
        path_to: args.path_to.clone(),
        depth: to_usize(depth),
        render_depth: args.render_depth.map(to_usize),
        max_nodes: to_usize(max_nodes),
    };
    Ok(spec.validate()?)
}

/// Port of `_describe_visualization`: one line saying what the page shows.
fn describe(args: &VisualizeArgs, depth: i64) -> String {
    if given(&args.path_from) {
        return format!(
            "path {} -> {}, depth {depth}",
            args.path_from.as_deref().unwrap_or_default(),
            args.path_to.as_deref().unwrap_or("None")
        );
    }
    let mut seeds: Vec<String> = args
        .seed_symbol
        .iter()
        .chain(&args.seed_file)
        .cloned()
        .collect();
    if args.seed_changed {
        seeds.push("changed files".into());
    }
    if let Some(flow) = args.seed_flow.as_deref().filter(|f| !f.is_empty()) {
        seeds.push(format!("flow {flow}"));
    }
    if seeds.is_empty() {
        return args.mode.clone();
    }
    let mut shown = seeds.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if seeds.len() > 3 {
        shown.push_str(&format!(", +{} more", seeds.len() - 3));
    }
    format!("neighbourhood of {shown}, depth {depth}")
}

/// Port of `_print_seed_budget`: what `--max-nodes` cost, so a trimmed view is never silent.
fn seed_budget_line(report: &SeedReport) -> Option<String> {
    if report.seeds_dropped > 0 {
        Some(format!(
            "  --max-nodes {} kept the {} best-connected of {} seed nodes; {} seeds and every \
             context hop were dropped",
            report.max_nodes, report.seeds, report.seeds_requested, report.seeds_dropped
        ))
    } else if report.truncated {
        Some(format!(
            "  --max-nodes {} trimmed the outer hops; every seed kept, {} nodes shipped",
            report.max_nodes, report.node_count
        ))
    } else {
        None
    }
}

/// The `--format json|graphml|cypher|obsidian` branch of the CRG handler: one file (or the
/// vault directory) in `data_dir` and one `<Format> exported: <path>` line. Like the CRG it
/// never reaches the `--serve` code, so `--serve` is ignored here.
fn export_format(repo: &Path, db: &Path, data_dir: &Path, format: &str) -> Result<(), Failure> {
    let (out, label) = match format {
        "json" => (data_dir.join("graph.json"), "JSON"),
        "graphml" => (data_dir.join("graph.graphml"), "GraphML"),
        "cypher" => (data_dir.join("graph.cypher"), "Neo4j Cypher"),
        "obsidian" => (data_dir.join("obsidian"), "Obsidian vault"),
        other => return Err(usage(format!("unknown --format {other}"))),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| failed(e.to_string()))?;
    runtime.block_on(async {
        let store = codegraph_graph::sqlite_store::SqliteGraphStore::open_at(db, repo)
            .map_err(|e| failed(format!("{e:#}")))?;
        let query = GraphQuery::new(store);
        let written = match format {
            "json" => export_json(&query, &out).await,
            "graphml" => export_graphml(&query, &out).await,
            "cypher" => export_cypher(&query, &out).await,
            _ => export_obsidian(&query, &out).await,
        };
        written.map_err(Failure::from)
    })?;
    println!("{label} exported: {}", out.display());
    Ok(())
}

/// Runs `codegraph visualize` and returns the process exit code. Errors go to stderr as
/// `visualize: <message>`: exit 2 for usage and seed errors, 1 for everything else.
pub fn run(args: &VisualizeArgs) -> i32 {
    match run_inner(args) {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("visualize: {}", failure.message);
            failure.code
        }
    }
}

fn run_inner(args: &VisualizeArgs) -> Result<(), Failure> {
    check_flags(args)?;
    if args.format == "svg" {
        return Err(usage("SVG export is not supported; use --format html"));
    }
    let repo = args
        .repo
        .clone()
        .or_else(|| args.path.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = std::path::absolute(&repo).map_err(|e| failed(e.to_string()))?;
    // CRG: an explicit --data-dir holds the graph too (`<data-dir>/graph.db`), and the page
    // and exports are written there.
    let data_dir = match &args.data_dir {
        Some(dir) => std::path::absolute(dir).map_err(|e| failed(e.to_string()))?,
        None => repo.join(codegraph_graph::sqlite_store::DATA_DIR),
    };
    let db = data_dir.join("graph.db");
    if !db.is_file() {
        return Err(failed(format!(
            "no graph at {}; run `codegraph build` first",
            db.display()
        )));
    }
    if args.format != "html" {
        return export_format(&repo, &db, &data_dir, &args.format);
    }

    let mut seed_files = args.seed_file.clone();
    if args.seed_changed {
        let base = seed_base(args.seed_changed_base.as_deref());
        let changed = codegraph_mcp_tools::git_changes::changed_paths_with_untracked(&repo, base);
        if changed.is_empty() {
            eprintln!("No changed files against {base}; nothing to seed.");
            return Ok(());
        }
        seed_files.extend(changed);
    }
    let spec = build_spec(args, seed_files)?;
    let mode = match args.mode.as_str() {
        "full" => RenderMode::Full,
        "community" => RenderMode::Community,
        "file" => RenderMode::File,
        _ => RenderMode::Auto,
    };
    let opts = VisualizeOptions {
        mode,
        spec,
        sidecar: args.sidecar,
        max_full_nodes: codegraph_graph::visualize::DEFAULT_MAX_FULL_NODES,
        max_full_edges: codegraph_graph::visualize::DEFAULT_MAX_FULL_EDGES,
    };
    let html_path = match &args.output {
        Some(path) => std::path::absolute(path).map_err(|e| failed(e.to_string()))?,
        None => data_dir.join("graph.html"),
    };
    if html_path.file_name().is_none() || html_path.is_dir() {
        return Err(usage(format!(
            "--output must name a file, not a directory: {}",
            html_path.display()
        )));
    }
    if html_path.extension().is_none_or(|e| e != "html") {
        return Err(usage(format!(
            "--output must be an .html file: {}",
            html_path.display()
        )));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| failed(e.to_string()))?;
    let outcome = runtime.block_on(async {
        let store = codegraph_graph::sqlite_store::SqliteGraphStore::open_at(&db, &repo)
            .map_err(|e| failed(format!("{e:#}")))?;
        let query = GraphQuery::new(store);
        render_html(&query, &html_path, &opts)
            .await
            .map_err(Failure::from)
    })?;
    drop(runtime);

    let depth = args
        .depth
        .unwrap_or(codegraph_graph::visualize::DEFAULT_DEPTH as i64);
    println!(
        "Visualisation ({}): {}",
        describe(args, depth),
        html_path.display()
    );
    if let Some(line) = outcome.report.as_ref().and_then(seed_budget_line) {
        println!("{line}");
    }
    if let Some(sidecar) = &outcome.sidecar_path {
        println!("Payload sidecar: {}", sidecar.display());
    }
    if args.serve {
        let dir = html_path.parent().unwrap_or(Path::new("."));
        let page = html_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| usage("--output file name must be UTF-8"))?;
        serve(dir, page, SERVE_PORT).map_err(|e| failed(format!("{e:#}")))?;
    } else {
        println!("Open in browser to explore.");
    }
    Ok(())
}

#[cfg(test)]
mod seed_base_tests {
    use super::seed_base;

    #[test]
    fn empty_or_missing_base_is_head_minus_one() {
        assert_eq!(seed_base(None), "HEAD~1");
        assert_eq!(seed_base(Some("")), "HEAD~1");
        assert_eq!(seed_base(Some("main")), "main");
    }
}
