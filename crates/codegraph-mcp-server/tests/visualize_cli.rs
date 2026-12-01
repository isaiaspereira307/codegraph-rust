// ABOUTME: End-to-end checks of `codegraph visualize`: flags, exit codes, messages and output files.
// ABOUTME: Runs the shipped binary on a copy of the visualize fixture graph, plus the `--serve` file server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SEED: &str = "/tmp/cgviz.SVKXpt/python/app/core.py::Base.run";

/// A temporary repository holding a copy of the fixture graph.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    copy_fixture_db(&dir.path().join(".code-review-graph"));
    dir
}

/// Copies the fixture graph to `<dir>/graph.db`, creating `dir` with the `*` .gitignore the
/// store writes there.
fn copy_fixture_db(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(".gitignore"), "*\n").unwrap();
    let src = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../codegraph-graph/tests/fixtures/visualize/graph.db"
    );
    std::fs::copy(src, dir.join("graph.db")).unwrap();
}

fn run(project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .arg("visualize")
        .args(args)
        .current_dir(project)
        .env("CODEGRAPH_CONFIG_PATH", project.join("missing-config.toml"))
        .env("CODEGRAPH_DEBUG", "0")
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn html_path(repo: &Path) -> PathBuf {
    std::path::absolute(repo)
        .unwrap()
        .join(".code-review-graph")
        .join("graph.html")
}

#[test]
fn visualize_writes_graph_html() {
    let repo = repo();
    let out = run(repo.path(), &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let html = html_path(repo.path());
    assert!(
        text.contains(&format!("Visualisation (auto): {}", html.display())),
        "{text}"
    );
    assert!(text.contains("Open in browser to explore."), "{text}");
    assert!(html.is_file());
    assert!(html.with_file_name("d3.v7.min.js").is_file());
}

#[test]
fn visualize_accepts_positional_path_and_data_dir() {
    let repo = repo();
    let invoker = tempfile::tempdir().unwrap();
    let data_dir = repo.path().join("exports/nested");
    copy_fixture_db(&data_dir);
    let out = run(
        invoker.path(),
        &[
            repo.path().to_str().unwrap(),
            "--mode",
            "file",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--sidecar",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Visualisation (file): "), "{text}");
    assert!(data_dir.join("graph.html").is_file());
    assert!(
        text.contains(&format!(
            "Payload sidecar: {}",
            data_dir.join("graph.data.js").display()
        )),
        "{text}"
    );
}

#[test]
fn visualize_seeded_view_describes_seed() {
    let repo = repo();
    let out = run(repo.path(), &["--repo", ".", "--seed-symbol", SEED]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&format!(
            "Visualisation (neighbourhood of {SEED}, depth 2): "
        )),
        "{}",
        stdout(&out)
    );
}

#[test]
fn visualize_seeded_max_nodes_reports_trimmed_hops() {
    let repo = repo();
    let out = run(repo.path(), &["--seed-symbol", SEED, "--max-nodes", "5"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out)
            .contains("  --max-nodes 5 trimmed the outer hops; every seed kept, 5 nodes shipped\n"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn visualize_seeded_max_nodes_reports_dropped_seeds() {
    let repo = repo();
    let out = run(
        repo.path(),
        &[
            "--seed-file",
            "/tmp/cgviz.SVKXpt/python/app/*.py",
            "--max-nodes",
            "5",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(
            "  --max-nodes 5 kept the 5 best-connected of 33 seed nodes; 28 seeds and every \
             context hop were dropped\n"
        ),
        "{}",
        stdout(&out)
    );
}

#[test]
fn visualize_rejects_unknown_seed() {
    let repo = repo();
    let out = run(repo.path(), &["--seed-symbol", "does_not_exist"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).starts_with("visualize: "), "{}", stderr(&out));
    assert!(!html_path(repo.path()).exists());
}

#[test]
fn visualize_rejects_depth_without_seed() {
    let repo = repo();
    let out = run(repo.path(), &["--depth", "3"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--depth only applies to a seeded view"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn visualize_rejects_negative_depth() {
    let repo = repo();
    let out = run(repo.path(), &["--seed-symbol", SEED, "--depth", "-1"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(stderr(&out), "visualize: depth must be >= 0, got -1\n");
    let out = run(repo.path(), &["--seed-symbol", SEED, "--max-nodes", "-3"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(stderr(&out), "visualize: max-nodes must be >= 1, got -3\n");
}

#[test]
fn visualize_rejects_aggregate_with_seed() {
    let repo = repo();
    let out = run(repo.path(), &["--mode", "community", "--seed-symbol", SEED]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).starts_with("visualize: --mode community aggregates the graph into bubbles"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn visualize_rejects_seed_changed_base_without_seed_changed() {
    let repo = repo();
    let out = run(repo.path(), &["--seed-changed-base", "HEAD"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "visualize: --seed-changed-base requires --seed-changed\n"
    );
}

#[test]
fn visualize_rejects_svg() {
    let repo = repo();
    let out = run(repo.path(), &["--format", "svg"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "visualize: SVG export is not supported; use --format html\n"
    );
}

fn data_dir(repo: &Path) -> PathBuf {
    std::path::absolute(repo)
        .unwrap()
        .join(".code-review-graph")
}

#[test]
fn visualize_export_to_a_directory_reports_path_and_reason() {
    let repo = repo();
    let blocked = data_dir(repo.path()).join("graph.graphml");
    std::fs::create_dir_all(&blocked).unwrap();
    let out = run(repo.path(), &["--format", "graphml"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains(&blocked.display().to_string()), "{err}");
    assert!(err.contains("Is a directory"), "{err}");
}

#[test]
fn visualize_format_graphml_writes_file() {
    let repo = repo();
    let out = run(repo.path(), &["--format", "graphml"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let path = data_dir(repo.path()).join("graph.graphml");
    assert_eq!(
        stdout(&out),
        format!("GraphML exported: {}\n", path.display())
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(r#"<?xml version="1.0" encoding="UTF-8"?>"#));
    assert!(text.ends_with("</graphml>"));
    assert!(!path.with_file_name("graph.html").exists());
}

#[test]
fn visualize_format_json_cypher_obsidian_write_outputs() {
    let repo = repo();
    let dir = data_dir(repo.path());
    for (format, name, message) in [
        ("json", "graph.json", "JSON exported"),
        ("cypher", "graph.cypher", "Neo4j Cypher exported"),
        ("obsidian", "obsidian", "Obsidian vault exported"),
    ] {
        let out = run(repo.path(), &["--format", format]);
        assert_eq!(out.status.code(), Some(0), "{format}: {}", stderr(&out));
        let path = dir.join(name);
        assert_eq!(stdout(&out), format!("{message}: {}\n", path.display()));
        assert!(path.exists(), "{format}");
    }
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("graph.json")).unwrap()).unwrap();
    assert!(!json["nodes"].as_array().unwrap().is_empty());
    assert!(dir.join("obsidian/_INDEX.md").is_file());
    assert!(
        std::fs::read_to_string(dir.join("graph.cypher"))
            .unwrap()
            .starts_with("// Generated by code-review-graph\n")
    );
}

#[test]
fn visualize_format_honours_data_dir_and_ignores_serve() {
    // The CRG's export branches never reach the --serve code: the flag is ignored.
    let repo = repo();
    let target = repo.path().join("exports/out");
    copy_fixture_db(&target);
    let out = run(
        repo.path(),
        &[
            "--format",
            "cypher",
            "--serve",
            "--data-dir",
            target.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let path = std::path::absolute(&target).unwrap().join("graph.cypher");
    assert_eq!(
        stdout(&out),
        format!("Neo4j Cypher exported: {}\n", path.display())
    );
    assert!(path.is_file());
}

#[test]
fn visualize_format_rejects_html_only_flags() {
    let repo = repo();
    let out = run(repo.path(), &["--format", "json", "--sidecar"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "visualize: --sidecar has no effect on --format json\n"
    );
    assert!(!data_dir(repo.path()).join("graph.json").exists());
}

#[test]
fn visualize_format_without_graph_fails() {
    let empty = tempfile::tempdir().unwrap();
    let out = run(empty.path(), &["--format", "graphml"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).starts_with("visualize: no graph at "));
}

#[test]
fn visualize_without_graph_fails() {
    let empty = tempfile::tempdir().unwrap();
    let out = run(empty.path(), &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).starts_with("visualize: no graph at "),
        "{}",
        stderr(&out)
    );
    assert!(!empty.path().join(".code-review-graph").exists());
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
}

#[test]
fn visualize_seed_changed_without_changes() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("zz_not_in_graph.py"), "x = 1\n").unwrap();
    git(repo.path(), &["add", "zz_not_in_graph.py"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let db_dir = repo.path().join(".code-review-graph");
    copy_fixture_db(&db_dir);
    let out = run(
        repo.path(),
        &["--seed-changed", "--seed-changed-base", "HEAD"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "No changed files against HEAD; nothing to seed.\n"
    );
    assert!(!db_dir.join("graph.html").exists());

    // A tracked edit becomes a file seed; this one is not in the fixture graph.
    std::fs::write(repo.path().join("zz_not_in_graph.py"), "x = 2\n").unwrap();
    let out = run(
        repo.path(),
        &["--seed-changed", "--seed-changed-base", "HEAD"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "visualize: no indexed file matches: zz_not_in_graph.py\n"
    );
}

#[test]
fn visualize_data_dir_is_where_the_graph_lives() {
    // CRG: with --data-dir the graph is read from <data-dir>/graph.db, and the page and
    // exports are written next to it. The repository needs no graph of its own.
    let repo = tempfile::tempdir().unwrap();
    let data_dir = repo.path().join("elsewhere");
    copy_fixture_db(&data_dir);
    let out = run(repo.path(), &["--data-dir", data_dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(data_dir.join("graph.html").is_file());
    let out = run(
        repo.path(),
        &["--format", "json", "--data-dir", data_dir.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(data_dir.join("graph.json").is_file());
    assert!(!repo.path().join(".code-review-graph").exists());
}

#[test]
fn visualize_data_dir_without_graph_fails_without_creating_it() {
    let repo = repo();
    let data_dir = repo.path().join("empty/out");
    for args in [vec![], vec!["--format", "json"]] {
        let mut args = args;
        args.extend(["--data-dir", data_dir.to_str().unwrap()]);
        let out = run(repo.path(), &args);
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert!(
            stderr(&out).starts_with(&format!(
                "visualize: no graph at {}",
                std::path::absolute(&data_dir)
                    .unwrap()
                    .join("graph.db")
                    .display()
            )),
            "{}",
            stderr(&out)
        );
        assert!(!data_dir.exists());
    }
}

/// A git repository with one commit and a copy of the fixture graph (ignored by git).
fn git_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("tracked.py"), "x = 1\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    copy_fixture_db(&repo.path().join(".code-review-graph"));
    repo
}

#[test]
fn visualize_seed_changed_includes_untracked_files() {
    // CRG `get_changed_files`: the diff against the base plus untracked, non-ignored files.
    let repo = git_repo();
    std::fs::write(repo.path().join("new_file.py"), "y = 1\n").unwrap();
    let out = run(
        repo.path(),
        &["--seed-changed", "--seed-changed-base", "HEAD"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "visualize: no indexed file matches: new_file.py\n"
    );
}

#[test]
fn visualize_seed_changed_unresolved_base_falls_back_to_status() {
    // A base git cannot resolve (HEAD~1 in a one-commit repo) falls back to `git status`,
    // which still reports working-tree edits and untracked files.
    let repo = git_repo();
    let out = run(repo.path(), &["--seed-changed"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "No changed files against HEAD~1; nothing to seed.\n"
    );
    std::fs::write(repo.path().join("tracked.py"), "x = 2\n").unwrap();
    let out = run(repo.path(), &["--seed-changed"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "visualize: no indexed file matches: tracked.py\n"
    );
}

#[test]
fn visualize_seed_changed_outside_git_seeds_nothing() {
    let repo = repo();
    let out = run(repo.path(), &["--seed-changed"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "No changed files against HEAD~1; nothing to seed.\n"
    );
    assert!(!html_path(repo.path()).exists());
}

fn get(addr: std::net::SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

/// A server on a free port over `dir`, which mirrors the default layout: the generated page
/// next to the graph database, its WAL and the write lock.
fn serve_store_dir() -> (tempfile::TempDir, std::net::SocketAddr) {
    let root = tempfile::tempdir().unwrap();
    let out_dir = root.path().join(".code-review-graph");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("graph.html"), "<html>ok</html>").unwrap();
    std::fs::write(out_dir.join("graph.data.js"), "window.x = 1;").unwrap();
    for store_file in ["graph.db", "graph.db-wal", "graph.db-shm", "write.lock"] {
        std::fs::write(out_dir.join(store_file), "secret").unwrap();
    }
    std::fs::write(root.path().join("outside.html"), "secret").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || codegraph_mcp_server::visualize::serve_on(listener, &out_dir));
    (root, addr)
}

fn get_path(addr: std::net::SocketAddr, path: &str) -> String {
    get(
        addr,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
            addr.port()
        ),
    )
}

#[test]
fn serve_rejects_path_traversal() {
    let (_root, addr) = serve_store_dir();

    let ok = get_path(addr, "/graph.html");
    assert!(ok.starts_with("HTTP/1.1 200 "), "{ok}");
    assert!(ok.contains("Content-Type: text/html"), "{ok}");
    assert!(ok.ends_with("<html>ok</html>"), "{ok}");

    let js = get_path(addr, "/graph.data.js?v=1");
    assert!(js.starts_with("HTTP/1.1 200 "), "{js}");
    assert!(js.contains("Content-Type: text/javascript"), "{js}");

    for path in [
        "/../outside.html",
        "/%2e%2e/outside.html",
        "/..%2foutside.html",
        "/d3.v7.min.js",
        "/missing.html",
        "/",
        "/%",
    ] {
        let resp = get_path(addr, path);
        assert!(resp.starts_with("HTTP/1.1 404 "), "{path}: {resp}");
        assert!(!resp.contains("secret"), "{path}: {resp}");
    }

    let post = get(
        addr,
        "POST /graph.html HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(post.starts_with("HTTP/1.1 405 "), "{post}");
}

#[test]
fn serve_refuses_store_files_in_output_dir() {
    let (_root, addr) = serve_store_dir();
    for path in [
        "/graph.db",
        "/graph.db-wal",
        "/graph.db-shm",
        "/write.lock",
        "/%67raph.db",
    ] {
        let resp = get_path(addr, path);
        assert!(resp.starts_with("HTTP/1.1 404 "), "{path}: {resp}");
        assert!(!resp.contains("secret"), "{path}: {resp}");
    }
}

#[test]
fn serve_checks_host_header() {
    let (_root, addr) = serve_store_dir();
    let port = addr.port();
    for host in [
        "localhost".to_string(),
        "LOCALHOST".to_string(),
        "127.0.0.1".to_string(),
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
    ] {
        let resp = get(
            addr,
            &format!("GET /graph.html HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        );
        assert!(resp.starts_with("HTTP/1.1 200 "), "{host}: {resp}");
    }
    for host in [
        "evil.example".to_string(),
        format!("evil.example:{port}"),
        format!("localhost:{}", port.wrapping_add(1)),
        "localhost.evil.example".to_string(),
        "127.0.0.1.nip.io".to_string(),
    ] {
        let resp = get(
            addr,
            &format!("GET /graph.html HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        );
        assert!(resp.starts_with("HTTP/1.1 403 "), "{host}: {resp}");
        assert!(!resp.contains("<html>ok</html>"), "{host}: {resp}");
    }
    let missing = get(addr, "GET /graph.html HTTP/1.1\r\n\r\n");
    assert!(missing.starts_with("HTTP/1.1 400 "), "{missing}");
}

#[test]
fn serve_reports_busy_port() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let err = codegraph_mcp_server::visualize::serve(dir.path(), "graph.html", port).unwrap_err();
    assert!(
        err.to_string()
            .starts_with(&format!("cannot bind 127.0.0.1:{port}: ")),
        "{err}"
    );
}

#[test]
fn visualize_output_writes_page_outside_the_data_dir() {
    let repo = repo();
    let out_dir = tempfile::tempdir().unwrap();
    let page = out_dir.path().join("views/uno.html");
    let out = run(
        repo.path(),
        &["--output", page.to_str().unwrap(), "--sidecar"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&format!("Visualisation (auto): {}", page.display())),
        "{}",
        stdout(&out)
    );
    assert!(page.is_file());
    assert!(page.with_file_name("d3.v7.min.js").is_file());
    assert!(page.with_file_name("uno.data.js").is_file());
    let data_dir = data_dir(repo.path());
    for name in ["graph.html", "d3.v7.min.js", "graph.data.js"] {
        assert!(
            !data_dir.join(name).exists(),
            "{name} written to the data dir"
        );
    }
}

#[test]
fn visualize_output_rejects_non_html_targets() {
    let repo = repo();
    let out = run(repo.path(), &["--format", "json", "--output", "x.html"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--output only applies to --format html"));

    let out = run(repo.path(), &["-o", ".code-review-graph/graph.db"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--output must be an .html file"));

    let out = run(repo.path(), &["-o", ".code-review-graph"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--output must name a file"));
}

#[test]
fn serve_answers_a_custom_page_name_and_its_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("uno.html"), "<html>ok</html>").unwrap();
    std::fs::write(dir.path().join("uno.data.js"), "window.x = 1;").unwrap();
    std::fs::write(dir.path().join("graph.html"), "secret").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let served = dir.path().to_path_buf();
    std::thread::spawn(move || {
        codegraph_mcp_server::visualize::serve_page_on(listener, &served, "uno.html")
    });
    assert!(get_path(addr, "/uno.html").starts_with("HTTP/1.1 200"));
    assert!(get_path(addr, "/uno.data.js").starts_with("HTTP/1.1 200"));
    assert!(get_path(addr, "/graph.html").starts_with("HTTP/1.1 404"));
}
