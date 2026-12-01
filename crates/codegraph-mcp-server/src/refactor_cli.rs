// ABOUTME: The `codegraph refactor` command: dead_code/suggest parity with code-review-graph.
// ABOUTME: Reads <data-dir>/graph.db and prints the refactor result JSON to stdout.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use serde_json::json;
use std::path::PathBuf;

#[derive(clap::Args, Debug, Clone)]
pub struct RefactorArgs {
    /// Refactoring mode: dead_code or suggest (rename reserved)
    pub mode: String,
    /// Symbol to rename (rename mode)
    #[arg(long)]
    pub old_name: Option<String>,
    /// New symbol name (rename mode)
    #[arg(long)]
    pub new_name: Option<String>,
    /// dead_code kind filter: Function or Class
    #[arg(long)]
    pub kind: Option<String>,
    /// dead_code file-path substring filter
    #[arg(long = "path")]
    pub file_pattern: Option<String>,
    /// Repository root (default: current directory)
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Graph data directory (default: <repo>/.code-review-graph)
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
}

pub fn run(args: &RefactorArgs) -> i32 {
    match run_inner(args) {
        Ok(result) => {
            let is_error = result.get("status").and_then(|s| s.as_str()) == Some("error");
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_else(|_| "{}".to_string())
            );
            if is_error { 1 } else { 0 }
        }
        Err(message) => {
            eprintln!("refactor: {message}");
            1
        }
    }
}

fn run_inner(args: &RefactorArgs) -> Result<serde_json::Value, String> {
    let mode = args.mode.as_str();
    let valid = ["dead_code", "suggest", "rename"];
    if !valid.contains(&mode) {
        return Ok(json!({
            "status": "error",
            "error": format!("Invalid mode '{}'. Must be one of: dead_code, rename, suggest", mode)
        }));
    }

    if mode == "rename" {
        if args.old_name.is_none() || args.new_name.is_none() {
            return Ok(json!({
                "status": "error",
                "error": "rename mode requires both old_name and new_name."
            }));
        }
        return Ok(json!({
            "status": "error",
            "error": "rename mode is not available yet"
        }));
    }

    let repo = args.repo.clone().unwrap_or_else(|| PathBuf::from("."));
    let repo = std::path::absolute(&repo).map_err(|e| e.to_string())?;
    let data_dir = match &args.data_dir {
        Some(dir) => std::path::absolute(dir).map_err(|e| e.to_string())?,
        None => repo.join(".code-review-graph"),
    };
    let db = data_dir.join("graph.db");
    if !db.is_file() {
        return Err(format!(
            "no graph at {}; run `codegraph build` first",
            db.display()
        ));
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    runtime.block_on(async {
        let store = SqliteGraphStore::open_at(&db, &repo).map_err(|e| format!("{e:#}"))?;
        let query = GraphQuery::new(store);
        match mode {
            "dead_code" => {
                let dead = query
                    .find_dead_code(args.kind.clone(), args.file_pattern.clone())
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                let total = dead.len();
                let items: Vec<serde_json::Value> = dead
                    .into_iter()
                    .map(|d| serde_json::to_value(d).unwrap_or(serde_json::Value::Null))
                    .collect();
                let shown = items.len();
                let truncated = shown < total;
                let shown_of = if shown < total {
                    format!(", showing {shown} of {total}")
                } else {
                    String::new()
                };
                Ok(json!({
                    "status": "ok",
                    "summary": format!("Found {total} dead code symbol(s){shown_of}."),
                    "dead_code": items,
                    "total": total,
                    "truncated": truncated,
                }))
            }
            "suggest" => {
                let suggestions = query
                    .suggest_refactorings()
                    .await
                    .map_err(|e| format!("{e:#}"))?;
                let total = suggestions.len();
                let items: Vec<serde_json::Value> = suggestions
                    .into_iter()
                    .map(|s| serde_json::to_value(s).unwrap_or(serde_json::Value::Null))
                    .collect();
                let shown = items.len();
                let truncated = shown < total;
                let shown_of = if shown < total {
                    format!(", showing {shown} of {total}")
                } else {
                    String::new()
                };
                Ok(json!({
                    "status": "ok",
                    "summary": format!("Generated {total} refactoring suggestion(s){shown_of}."),
                    "suggestions": items,
                    "total": total,
                    "truncated": truncated,
                }))
            }
            _ => Ok(json!({"status":"error","error":"unreachable"})),
        }
    })
}
