// ABOUTME: Renders the interactive HTML page for `codegraph visualize`, a port of code-review-graph's generate_html.
// ABOUTME: Embeds the CRG templates and D3 build, escapes the payload and optionally writes a data sidecar.

use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::visualize::{
    NeighbourhoodSpec, RenderMode, SeedReport, VisualizeError, aggregate_community, aggregate_file,
    export_graph_data, has_community_data, resolve_auto_mode, seed_report,
};
use std::path::{Path, PathBuf};

const FULL_TEMPLATE: &str = include_str!("../assets/visualize/full.html");
const AGGREGATED_TEMPLATE: &str = include_str!("../assets/visualize/aggregated.html");
const D3_BYTES: &[u8] = include_bytes!("../assets/visualize/d3.v7.min.js");

const D3_LOCAL_FILENAME: &str = "d3.v7.min.js";
const D3_CDN_URL: &str = "https://d3js.org/d3.v7.min.js";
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

fn mode_name(mode: RenderMode) -> &'static str {
    match mode {
        RenderMode::Auto => "auto",
        RenderMode::Full => "full",
        RenderMode::Community => "community",
        RenderMode::File => "file",
    }
}

fn d3_script_tags() -> String {
    let local = format!(r#"<script src="{D3_LOCAL_FILENAME}" integrity="{D3_SRI_HASH}"></script>"#);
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
    let report = seeded.then(|| {
        let mut report = seed_report(&data);
        if data.get("neighbourhood").is_none() {
            report.max_nodes = spec.max_nodes;
        }
        report
    });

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
    std::fs::create_dir_all(dir).map_err(store_error)?;

    // Trusted tags go in BEFORE the graph data: a node named __D3_SCRIPTS__ must stay text.
    let html = template.replace("__D3_SCRIPTS__", &d3_script_tags());
    let (sidecar_tag, expr, sidecar_path) = if opts.sidecar {
        let name = sidecar_name(out);
        let path = dir.join(&name);
        std::fs::write(&path, format!("{SIDECAR_GLOBAL} = {data_json};\n")).map_err(store_error)?;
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
    std::fs::write(out, html).map_err(store_error)?;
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

/// Port of the `--serve` viewer: the CRG's `http.server` on localhost.
const SERVE_PORT: u16 = 8765;
const SEED_CHANGED_DEFAULT_BASE: &str = "HEAD~1";
const EXIT_USAGE: i32 = 2;
const EXIT_FAILED: i32 = 1;
/// Longest request head (request line plus headers) the viewer reads.
const MAX_REQUEST_HEAD: u64 = 16 * 1024;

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
    /// Seed from the files changed against --seed-changed-base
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
    /// Output directory (default: <repo>/.code-review-graph; created if missing)
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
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

/// Files changed against `base`, relative to `repo` (the `detect_changes` collector:
/// staged and unstaged tracked changes; files outside `repo` are left out).
fn changed_seed_files(repo: &Path, base: &str) -> Result<Vec<String>, Failure> {
    let files = codegraph_mcp_tools::git_changes::changed_files(repo, base).map_err(usage)?;
    let prefix = std::process::Command::new("git")
        .args(["rev-parse", "--show-prefix"])
        .current_dir(repo)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Ok(files
        .into_iter()
        .filter_map(|f| f.path.strip_prefix(prefix.as_str()).map(str::to_string))
        .collect())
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
    match args.format.as_str() {
        "html" => {}
        "svg" => return Err(usage("SVG export is not supported; use --format html")),
        other => {
            return Err(usage(format!(
                "--format {other} is not yet supported; use --format html"
            )));
        }
    }
    let repo = args
        .repo
        .clone()
        .or_else(|| args.path.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = std::path::absolute(&repo).map_err(|e| failed(e.to_string()))?;
    let db = repo.join(".code-review-graph").join("graph.db");
    if !db.is_file() {
        return Err(failed(format!(
            "no graph at {}; run `codegraph build` first",
            db.display()
        )));
    }
    let data_dir = match &args.data_dir {
        Some(dir) => {
            let dir = std::path::absolute(dir).map_err(|e| failed(e.to_string()))?;
            std::fs::create_dir_all(&dir)
                .map_err(|e| failed(format!("cannot create {}: {e}", dir.display())))?;
            dir
        }
        None => repo.join(".code-review-graph"),
    };

    let mut seed_files = args.seed_file.clone();
    if args.seed_changed {
        let base = args
            .seed_changed_base
            .as_deref()
            .unwrap_or(SEED_CHANGED_DEFAULT_BASE);
        let changed = changed_seed_files(&repo, base)?;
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
    let html_path = data_dir.join("graph.html");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| failed(e.to_string()))?;
    let outcome = runtime.block_on(async {
        let store = codegraph_graph::sqlite_store::SqliteGraphStore::open(&repo)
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
        serve(dir, SERVE_PORT).map_err(|e| failed(format!("{e:#}")))?;
    } else {
        println!("Open in browser to explore.");
    }
    Ok(())
}

/// Serves the files of `dir` on `127.0.0.1:<port>` until the process is stopped.
pub fn serve(dir: &Path, port: u16) -> anyhow::Result<()> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
    println!("Serving at http://localhost:{port}/graph.html");
    println!("Press Ctrl+C to stop.");
    serve_on(listener, dir)
}

/// The `serve` loop on an already bound listener (tests bind port 0). Answers GET requests
/// for the files `codegraph visualize` generates in `dir` ([`SERVED_FILES`]); anything else
/// is a 404 (or 405). The `Host` header must name localhost or 127.0.0.1, optionally with the
/// bound port (400 when missing, 403 otherwise), so a DNS-rebinding page cannot read it.
#[doc(hidden)]
pub fn serve_on(listener: std::net::TcpListener, dir: &Path) -> anyhow::Result<()> {
    let port = listener.local_addr()?.port();
    let dir = std::sync::Arc::new(dir.to_path_buf());
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let dir = std::sync::Arc::clone(&dir);
        // One thread per connection: a browser's idle pre-connect must not stall the page.
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &dir, port);
        });
    }
    Ok(())
}

/// The only names `--serve` answers: the page, its sidecar and D3. The CLI always writes
/// `graph.html`, so the sidecar is always `graph.data.js`. The graph database, its WAL and
/// the write lock live in the same directory by default and must never be served.
const SERVED_FILES: &[&str] = &["graph.html", "graph.data.js", D3_LOCAL_FILENAME];

/// True when a `Host` header value names this server: localhost or 127.0.0.1, with no port
/// or the bound one.
fn allowed_host(host: &str, port: u16) -> bool {
    let host = host.trim();
    let (name, host_port) = match host.rsplit_once(':') {
        Some((name, p)) => (name, Some(p)),
        None => (host, None),
    };
    let name_ok = name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1";
    name_ok && host_port.is_none_or(|p| p.parse::<u16>().ok() == Some(port))
}

fn handle_connection(
    mut stream: std::net::TcpStream,
    dir: &Path,
    port: u16,
) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut reader = BufReader::new((&stream).take(MAX_REQUEST_HEAD));
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut host: Option<String> = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("host")
        {
            host = Some(value.trim().to_string());
        }
    }
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let text = "text/plain; charset=utf-8";
    let (status, content_type, body) = if host.is_none() {
        ("400 Bad Request", text, b"Missing Host header".to_vec())
    } else if !host.as_deref().is_some_and(|h| allowed_host(h, port)) {
        ("403 Forbidden", text, b"Forbidden".to_vec())
    } else if method != "GET" {
        (
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed".to_vec(),
        )
    } else {
        match served_file(dir, target) {
            Some((path, content_type)) => match std::fs::read(&path) {
                Ok(body) => ("200 OK", content_type, body),
                Err(_) => not_found(),
            },
            None => not_found(),
        }
    };
    let allow = if status.starts_with("405") {
        "Allow: GET\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{allow}\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn not_found() -> (&'static str, &'static str, Vec<u8>) {
    (
        "404 Not Found",
        "text/plain; charset=utf-8",
        b"Not Found".to_vec(),
    )
}

/// The file a request target names, if it is one of [`SERVED_FILES`] (after percent-decoding)
/// and a regular file directly inside `dir`.
fn served_file(dir: &Path, target: &str) -> Option<(PathBuf, &'static str)> {
    let path = target.split(['?', '#']).next()?;
    let name = percent_decode(path.strip_prefix('/')?)?;
    if !SERVED_FILES.contains(&name.as_str()) {
        return None;
    }
    let file = dir.join(&name);
    if !std::fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let content_type = match Path::new(&name).extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    Some((file, content_type))
}

/// `%XX` decoding; `None` on a malformed escape or a non-UTF-8 result.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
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
        let db_dir = dir.path().join(".code-review-graph");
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
