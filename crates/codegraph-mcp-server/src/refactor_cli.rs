// ABOUTME: The `codegraph refactor` command: rename/dead_code/suggest/apply parity with
// ABOUTME: code-review-graph. Reads <data-dir>/graph.db and prints the refactor result JSON.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use codegraph_mcp_tools::{
    apply_refactor_response, is_apply_business_error, is_rename_target_miss,
    rename_preview_response,
};
use serde_json::json;
use std::path::PathBuf;

#[derive(clap::Args, Debug, Clone)]
pub struct RefactorArgs {
    /// Refactoring mode: rename, dead_code, suggest or apply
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
    /// Graph data directory (default: <repo>/.codegraph)
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Preview id to apply, from `codegraph refactor rename` (apply mode)
    #[arg(long)]
    pub refactor_id: Option<String>,
    /// Print the would-be diffs without writing anything (apply mode)
    #[arg(long)]
    pub dry_run: bool,
    /// Max per-file diffs in a dry run, capped at 150 (apply mode)
    #[arg(long)]
    pub max_diff_files: Option<i64>,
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
    let valid = ["rename", "dead_code", "suggest", "apply"];
    if !valid.contains(&mode) {
        return Ok(json!({
            "status": "error",
            "error": format!(
                "Invalid mode '{}'. Must be one of: apply, dead_code, rename, suggest",
                mode
            )
        }));
    }

    let repo = args.repo.clone().unwrap_or_else(|| PathBuf::from("."));
    let repo = std::path::absolute(&repo).map_err(|e| e.to_string())?;
    let data_dir = match &args.data_dir {
        Some(dir) => std::path::absolute(dir).map_err(|e| e.to_string())?,
        None => repo.join(codegraph_graph::sqlite_store::DATA_DIR),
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
            // The CRG's CLI calls refactor_func with the default max_results
            // (50) and detail_level (standard); so does the rename here.
            "rename" => {
                let (Some(old), Some(new)) = (args.old_name.clone(), args.new_name.clone()) else {
                    return Ok(json!({
                        "status": "error",
                        "error": "rename mode requires both old_name and new_name."
                    }));
                };
                match query.rename_preview(old.clone(), new.clone()).await {
                    Ok(preview) => Ok(rename_preview_response(
                        &preview, &old, &new, 50, "standard",
                    )),
                    Err(e) => {
                        let message = format!("{e:#}");
                        if is_rename_target_miss(&message) {
                            Ok(json!({
                                "status": "not_found",
                                "summary": format!("No node found matching '{old}'.")
                            }))
                        } else {
                            Err(message)
                        }
                    }
                }
            }
            "apply" => {
                let Some(refactor_id) = args.refactor_id.clone() else {
                    return Ok(json!({
                        "status": "error",
                        "error": "apply mode requires --refactor-id."
                    }));
                };
                // The graph layer is asked for every diff so the response can
                // be cut at the caller's max_diff_files with diffs_total
                // intact, exactly like the CRG's tool.
                match query
                    .apply_refactor(refactor_id, args.dry_run, i64::MAX)
                    .await
                {
                    Ok(result) => Ok(apply_refactor_response(
                        &result,
                        args.max_diff_files.unwrap_or(25),
                    )),
                    Err(e) => {
                        let message = format!("{e:#}");
                        if is_apply_business_error(&message) {
                            Ok(json!({"status": "error", "error": message}))
                        } else {
                            Err(message)
                        }
                    }
                }
            }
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
