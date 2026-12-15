// ABOUTME: Exercises `codegraph uninstall` against projects set up by `codegraph init`.
// ABOUTME: Checks that user content survives, runs are idempotent and failures write nothing.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

fn run(arguments: &[&str], directory: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .args(arguments)
        .current_dir(directory)
        .env(
            "CODEGRAPH_CONFIG_PATH",
            directory.join("missing-config.toml"),
        )
        .env("CODEGRAPH_DEBUG", "0")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

const AGENTS: &str = "# Team rules\nKeep team rules.\n";
const CLAUDE: &str = "# Claude rules\nKeep Claude rules.\n";
const SETTINGS: &str = r#"{"permissions":{"deny":["Bash(rm:*)"]}}"#;

fn project() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("AGENTS.md"), AGENTS).unwrap();
    fs::write(project.path().join("CLAUDE.md"), CLAUDE).unwrap();
    fs::create_dir(project.path().join(".claude")).unwrap();
    fs::write(project.path().join(".claude/settings.json"), SETTINGS).unwrap();
    project
}

fn read(project: &Path, name: &str) -> String {
    fs::read_to_string(project.join(name)).unwrap()
}

#[test]
fn uninstall_restores_the_project_and_keeps_user_content() {
    let project = project();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    assert!(project.path().join(".codex/hooks.json").exists());

    ok(&run(&["uninstall"], project.path()));

    assert_eq!(read(project.path(), "AGENTS.md"), AGENTS);
    assert_eq!(read(project.path(), "CLAUDE.md"), CLAUDE);
    let settings: Value =
        serde_json::from_str(&read(project.path(), ".claude/settings.json")).unwrap();
    assert_eq!(settings, serde_json::from_str::<Value>(SETTINGS).unwrap());
    assert!(!project.path().join(".codex").exists());
}

#[test]
fn files_created_by_init_disappear_when_nothing_else_is_in_them() {
    let project = tempfile::tempdir().unwrap();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    ok(&run(&["uninstall"], project.path()));
    let left: Vec<_> = fs::read_dir(project.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[test]
fn hooks_flag_limits_removal_to_one_harness() {
    let project = project();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    ok(&run(&["uninstall", "--hooks", "claude"], project.path()));
    assert_eq!(read(project.path(), "CLAUDE.md"), CLAUDE);
    assert!(read(project.path(), "AGENTS.md").contains("codegraph:begin"));
    assert!(project.path().join(".codex/hooks.json").exists());
    let settings = read(project.path(), ".claude/settings.json");
    assert!(!settings.contains("codegraph hooks emit"));
}

#[test]
fn second_run_dry_run_and_untouched_projects_change_nothing() {
    let untouched = project();
    let out = ok(&run(&["uninstall"], untouched.path()));
    assert!(out.contains("Nothing to remove"));
    assert_eq!(read(untouched.path(), "AGENTS.md"), AGENTS);

    let project = project();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    let dry = ok(&run(&["uninstall", "--dry-run"], project.path()));
    assert!(dry.contains("Would update") && dry.contains("AGENTS.md"));
    assert!(read(project.path(), "AGENTS.md").contains("codegraph:begin"));

    ok(&run(&["uninstall"], project.path()));
    let again = ok(&run(&["uninstall"], project.path()));
    assert!(again.contains("Nothing to remove"));
}

#[test]
fn invalid_json_fails_before_any_file_changes() {
    let project = project();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    fs::write(project.path().join(".codex/hooks.json"), "{ not json").unwrap();
    let before = read(project.path(), ".claude/settings.json");

    let output = run(&["uninstall"], project.path());
    assert!(!output.status.success());
    assert_eq!(read(project.path(), ".claude/settings.json"), before);
    assert!(read(project.path(), "AGENTS.md").contains("codegraph:begin"));
}

#[test]
fn purge_index_is_the_only_way_to_delete_the_graph() {
    let project = project();
    let index = project.path().join(".codegraph");
    fs::create_dir(&index).unwrap();
    fs::write(index.join("graph.db"), b"x").unwrap();
    ok(&run(&["uninstall"], project.path()));
    assert!(index.join("graph.db").exists());
    ok(&run(&["uninstall", "--purge-index"], project.path()));
    assert!(!index.exists());
}

#[test]
fn git_post_commit_block_is_removed_and_user_lines_stay() {
    let project = project();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(project.path())
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    let hook = project.path().join(".git/hooks/post-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
    ok(&run(&["hooks", "git", "install"], project.path()));
    assert!(fs::read_to_string(&hook).unwrap().contains("codegraph"));

    ok(&run(&["uninstall"], project.path()));
    assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");
}

#[test]
fn init_installs_review_skills_for_claude_only_and_uninstall_removes_them() {
    let project = project();
    ok(&run(
        &["init", "--hooks", "codex", "--no-index"],
        project.path(),
    ));
    assert!(!project.path().join(".claude/skills").exists());

    ok(&run(
        &["init", "--hooks", "claude", "--no-index"],
        project.path(),
    ));
    for name in ["review-changes", "review-delta", "review-pr"] {
        let dir = project.path().join(".claude/skills").join(name);
        assert!(read(project.path(), &format!(".claude/skills/{name}/SKILL.md")).contains(name));
        assert!(dir.join(".codegraph-managed").exists());
    }

    ok(&run(&["uninstall"], project.path()));
    assert!(!project.path().join(".claude/skills").exists());
    let settings: Value =
        serde_json::from_str(&read(project.path(), ".claude/settings.json")).unwrap();
    assert_eq!(settings, serde_json::from_str::<Value>(SETTINGS).unwrap());
}

#[test]
fn a_users_own_skill_with_the_same_name_is_kept() {
    let project = project();
    let mine = project.path().join(".claude/skills/review-pr");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("SKILL.md"), "mine\n").unwrap();

    let output = run(&["init", "--hooks", "claude", "--no-index"], project.path());
    ok(&output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("Skipping skill review-pr"));
    assert_eq!(fs::read_to_string(mine.join("SKILL.md")).unwrap(), "mine\n");
    assert!(
        project
            .path()
            .join(".claude/skills/review-changes/SKILL.md")
            .exists()
    );

    ok(&run(&["uninstall"], project.path()));
    assert_eq!(fs::read_to_string(mine.join("SKILL.md")).unwrap(), "mine\n");
    assert!(
        !project
            .path()
            .join(".claude/skills/review-changes")
            .exists()
    );
}

#[test]
fn mcp_flag_registers_servers_and_uninstall_removes_only_ours() {
    let project = project();
    fs::write(
        project.path().join(".mcp.json"),
        r#"{"mcpServers":{"other":{"command":"x"}}}"#,
    )
    .unwrap();
    fs::create_dir_all(project.path().join(".codex")).unwrap();
    fs::write(
        project.path().join(".codex/config.toml"),
        "# mine\nmodel = \"m\"\n",
    )
    .unwrap();

    ok(&run(
        &["init", "--hooks", "both", "--mcp", "--no-index"],
        project.path(),
    ));
    let mcp: Value = serde_json::from_str(&read(project.path(), ".mcp.json")).unwrap();
    assert_eq!(mcp["mcpServers"]["codegraph"]["args"][0], "start");
    assert_eq!(mcp["mcpServers"]["other"]["command"], "x");
    let toml = read(project.path(), ".codex/config.toml");
    assert!(toml.starts_with("# mine\n") && toml.contains("[mcp_servers.codegraph]"));

    ok(&run(&["uninstall"], project.path()));
    let mcp: Value = serde_json::from_str(&read(project.path(), ".mcp.json")).unwrap();
    assert_eq!(
        mcp,
        serde_json::json!({"mcpServers":{"other":{"command":"x"}}})
    );
    assert_eq!(
        read(project.path(), ".codex/config.toml"),
        "# mine\nmodel = \"m\"\n"
    );
}

#[test]
fn mcp_files_are_not_created_without_the_flag_and_mcp_needs_a_harness() {
    let project = project();
    ok(&run(
        &["init", "--hooks", "both", "--no-index"],
        project.path(),
    ));
    assert!(!project.path().join(".mcp.json").exists());
    assert!(!project.path().join(".codex/config.toml").exists());

    let other = tempfile::tempdir().unwrap();
    let output = run(
        &["init", "--hooks", "none", "--mcp", "--no-index"],
        other.path(),
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--hooks"));
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn mcp_only_file_created_by_init_is_deleted_by_uninstall() {
    let project = tempfile::tempdir().unwrap();
    ok(&run(
        &["init", "--hooks", "both", "--mcp", "--no-index"],
        project.path(),
    ));
    assert!(project.path().join(".mcp.json").exists());
    ok(&run(&["uninstall"], project.path()));
    assert_eq!(fs::read_dir(project.path()).unwrap().count(), 0);
}

#[test]
fn opencode_init_is_fully_undone_and_a_users_config_is_restored_byte_for_byte() {
    let empty = tempfile::tempdir().unwrap();
    ok(&run(
        &["init", "--agent", "opencode", "--no-index"],
        empty.path(),
    ));
    assert!(empty.path().join("opencode.json").exists());
    ok(&run(&["uninstall", "--agent", "opencode"], empty.path()));
    assert!(!empty.path().join("opencode.json").exists());
    assert!(!empty.path().join("AGENTS.md").exists());
    // init writes both instruction files for every selection; CLAUDE.md is Claude Code's.
    ok(&run(&["uninstall"], empty.path()));
    let left: Vec<_> = fs::read_dir(empty.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");

    let project = project();
    let mine = "{\n  // mine\n  \"model\": \"x/y\",\n  \"mcp\": { \"servers\": { \"other\": { \"type\": \"local\", \"command\": [\"o\"] } } },\n}\n";
    fs::write(project.path().join("opencode.jsonc"), mine).unwrap();
    ok(&run(
        &["init", "--agent", "all", "--no-index"],
        project.path(),
    ));
    assert!(read(project.path(), "opencode.jsonc").contains("\"codegraph\""));
    ok(&run(&["uninstall"], project.path()));
    assert_eq!(read(project.path(), "opencode.jsonc"), mine);
    assert_eq!(read(project.path(), "AGENTS.md"), AGENTS);
    assert_eq!(read(project.path(), "CLAUDE.md"), CLAUDE);
}

#[test]
fn shared_agents_block_stays_while_codex_or_opencode_still_uses_it() {
    let project = project();
    ok(&run(
        &["init", "--agent", "codex,opencode", "--no-index"],
        project.path(),
    ));
    ok(&run(&["uninstall", "--agent", "codex"], project.path()));
    assert!(!project.path().join(".codex").exists());
    assert!(read(project.path(), "AGENTS.md").contains("codegraph:begin"));
    assert!(project.path().join("opencode.json").exists());

    ok(&run(&["uninstall", "--agent", "opencode"], project.path()));
    assert_eq!(read(project.path(), "AGENTS.md"), AGENTS);
    assert!(!project.path().join("opencode.json").exists());
    // CLAUDE.md belongs to Claude Code, which was not removed.
    assert!(read(project.path(), "CLAUDE.md").contains("codegraph:begin"));
}

#[test]
fn a_users_own_opencode_codegraph_entry_is_kept() {
    let project = project();
    let own = r#"{"mcp":{"servers":{"codegraph":{"type":"local","command":["/opt/cg","start","stdio"]}}}}"#;
    fs::write(project.path().join("opencode.json"), own).unwrap();
    ok(&run(
        &["init", "--agent", "opencode", "--no-index"],
        project.path(),
    ));
    assert_eq!(read(project.path(), "opencode.json"), own);
    ok(&run(&["uninstall"], project.path()));
    assert_eq!(read(project.path(), "opencode.json"), own);
}

#[test]
fn git_hook_with_a_missing_end_marker_is_left_untouched() {
    let project = project();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(project.path())
            .output()
            .unwrap()
            .status
            .success()
    );
    let hook = project.path().join(".git/hooks/post-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let broken = "#!/bin/sh\necho mine\n# >>> codegraph post-commit >>>\necho also mine\n";
    fs::write(&hook, broken).unwrap();

    let output = run(&["uninstall"], project.path());
    assert!(!output.status.success());
    assert_eq!(fs::read_to_string(&hook).unwrap(), broken);
}
