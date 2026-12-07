// ABOUTME: Exercises `codegraph register|unregister|repos` against a temporary CODEGRAPH_HOME.
// ABOUTME: Runs the built binary so output text and exit codes match CRG's CLI.

use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

fn run(args: &[&str], home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .args(args)
        .current_dir(home)
        .env("CODEGRAPH_HOME", home.join("crg"))
        .env("CODEGRAPH_DEBUG", "0")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn register_unregister_repos_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("app");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let canon = fs::canonicalize(&repo).unwrap();
    let canon = canon.display();

    let o = run(
        &["register", repo.to_str().unwrap(), "--alias", "app"],
        tmp.path(),
    );
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(out(&o), format!("Registered: {canon} (alias: app)\n"));

    let o = run(&["repos"], tmp.path());
    assert!(
        out(&o).contains(&format!("  {canon}  (app)")),
        "{}",
        out(&o)
    );

    let o = run(&["unregister", "app"], tmp.path());
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(out(&o), "Unregistered: app\n");

    let o = run(&["unregister", "app"], tmp.path());
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(out(&o), "Not found: app\n");

    let o = run(&["repos"], tmp.path());
    assert!(out(&o).contains("No repositories registered."));
    assert!(out(&o).contains("Use: codegraph register <path> [--alias name]"));
}

#[test]
fn register_bad_path_exits_1() {
    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let o = run(&["register", plain.to_str().unwrap()], tmp.path());
    assert_eq!(o.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("does not look like a repository"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn repos_shows_missing_data_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let crg = tmp.path().join("crg");
    fs::create_dir_all(&crg).unwrap();
    let missing = tmp.path().join("nope");
    let body = serde_json::json!({"repos": [{"path": "/x/y", "data_dir": missing}]});
    fs::write(crg.join("registry.json"), body.to_string()).unwrap();
    let o = run(&["repos"], tmp.path());
    assert!(
        out(&o).contains(&format!("    data_dir: {} [MISSING]", missing.display())),
        "{}",
        out(&o)
    );
}
