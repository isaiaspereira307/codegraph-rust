// ABOUTME: The `codegraph wiki` command: writes one markdown page per community plus an index.
// ABOUTME: Port of code-review-graph's cli.py wiki handling; reads <data-dir>/graph.db, writes <data-dir>/wiki.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use std::path::PathBuf;

/// Flags of `codegraph wiki`, the same as `code-review-graph wiki`.
#[derive(clap::Args, Debug, Clone)]
pub struct WikiArgs {
    /// Repository root (default: current directory)
    #[arg(value_name = "PATH", conflicts_with = "repo")]
    pub path: Option<PathBuf>,
    /// Repository root (default: current directory)
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Regenerate all pages even if content unchanged
    #[arg(long)]
    pub force: bool,
    /// Graph data directory: reads <dir>/graph.db and writes <dir>/wiki
    /// (default: <repo>/.codegraph)
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
}

/// Runs `codegraph wiki` and returns the process exit code; errors go to stderr as
/// `wiki: <message>` with exit 1.
pub fn run(args: &WikiArgs) -> i32 {
    match run_inner(args) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("wiki: {message}");
            1
        }
    }
}

fn run_inner(args: &WikiArgs) -> Result<(), String> {
    let repo = args
        .repo
        .clone()
        .or_else(|| args.path.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = std::path::absolute(&repo).map_err(|e| e.to_string())?;
    let data_dir = match &args.data_dir {
        Some(dir) => {
            let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            dir
        }
        None => repo.join(codegraph_graph::sqlite_store::DATA_DIR),
    };
    let db = data_dir.join("graph.db");
    if !db.is_file() {
        return Err(format!(
            "no graph at {}; run `codegraph build` first",
            db.display()
        ));
    }
    let wiki_dir = data_dir.join("wiki");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let report = runtime.block_on(async {
        let store = SqliteGraphStore::open_at(&db, &repo).map_err(|e| format!("{e:#}"))?;
        let query = GraphQuery::new(store);
        codegraph_mcp_tools::wiki::generate_wiki(&query, &wiki_dir, args.force)
            .await
            .map_err(|e| format!("{e:#}"))
    })?;
    let total = report.pages_generated + report.pages_updated + report.pages_unchanged;
    println!(
        "Wiki: {} new, {} updated, {} unchanged ({total} total pages)",
        report.pages_generated, report.pages_updated, report.pages_unchanged
    );
    println!("Output: {}", wiki_dir.display());
    Ok(())
}
