// ABOUTME: End-to-end checks of `codegraph wiki`: output lines, written pages and --data-dir.
// ABOUTME: Runs the shipped binary on a copy of the visualize fixture graph.

use std::path::Path;
use std::process::{Command, Output};

fn copy_fixture_db(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let src = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../codegraph-graph/tests/fixtures/visualize/graph.db"
    );
    std::fs::copy(src, dir.join("graph.db")).unwrap();
}

fn run(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .arg("wiki")
        .args(args)
        .current_dir(cwd)
        .env("CODEGRAPH_CONFIG_PATH", cwd.join("missing-config.toml"))
        .env("CODEGRAPH_DEBUG", "0")
        .output()
        .unwrap()
}

fn lines(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn wiki_writes_pages_and_reports_counts() {
    let repo = tempfile::tempdir().unwrap();
    let data = repo.path().join(".code-review-graph");
    copy_fixture_db(&data);
    let repo_arg = repo.path().to_str().unwrap();

    let out = run(repo.path(), &[repo_arg]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got = lines(&out);
    assert_eq!(
        got[0],
        "Wiki: 13 new, 0 updated, 0 unchanged (13 total pages)"
    );
    assert_eq!(
        got[1],
        format!(
            "Output: {}",
            std::path::absolute(&data).unwrap().join("wiki").display()
        )
    );
    assert!(data.join("wiki/index.md").is_file());

    let again = run(repo.path(), &[repo_arg]);
    assert_eq!(
        lines(&again)[0],
        "Wiki: 0 new, 0 updated, 13 unchanged (13 total pages)"
    );
}

#[test]
fn wiki_data_dir_reads_and_writes_there() {
    let cwd = tempfile::tempdir().unwrap();
    let data = cwd.path().join("elsewhere");
    copy_fixture_db(&data);
    let out = run(cwd.path(), &["--data-dir", data.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        lines(&out)[0],
        "Wiki: 13 new, 0 updated, 0 unchanged (13 total pages)"
    );
    assert!(data.join("wiki/index.md").is_file());
}

#[test]
fn wiki_without_graph_fails() {
    let cwd = tempfile::tempdir().unwrap();
    let out = run(cwd.path(), &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no graph at"));
}
