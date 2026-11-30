// ABOUTME: Changed line ranges per file from `git diff -U0 <base>` and 90-day commit churn per file.
// ABOUTME: Reads only git's output; a directory that is not a git work tree is an error, never a fallback.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// One file of the diff with the new-side line ranges (inclusive) that changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Path relative to the repository top-level, as git prints it.
    pub path: String,
    pub lines: Vec<(i32, i32)>,
}

/// Parses `git diff -U0` output. Each hunk `+c,d` marks lines c..c+d-1 of the new file. A
/// pure deletion (`d` = 0) marks the line just before the removal, so the node that lost lines
/// still matches. Deleted files (`+++ /dev/null`) are skipped: they have no new-side lines.
pub fn parse_zero_context_diff(diff: &str) -> Vec<ChangedFile> {
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut current: Option<usize> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            current = if path == "/dev/null" {
                None
            } else {
                let path = path.strip_prefix("b/").unwrap_or(path);
                files.push(ChangedFile {
                    path: path.to_string(),
                    lines: Vec::new(),
                });
                Some(files.len() - 1)
            };
        } else if let (Some(ix), Some(hunk)) = (current, line.strip_prefix("@@ ")) {
            let new_side = hunk.split_whitespace().find(|t| t.starts_with('+'));
            let Some((start, count)) = new_side.and_then(|t| parse_range(&t[1..])) else {
                continue;
            };
            let range = if count == 0 {
                let line = start.max(1);
                (line, line)
            } else {
                (start, start + count - 1)
            };
            files[ix].lines.push(range);
        }
    }
    files
}

/// `start[,count]`; a missing count means 1.
fn parse_range(text: &str) -> Option<(i32, i32)> {
    match text.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

/// Files and changed lines of the work tree against `base` (staged and unstaged tracked
/// changes; untracked files are not listed). Errors when `root` is not inside a git work tree
/// or when git rejects `base`.
pub fn changed_files(root: &Path, base: &str) -> Result<Vec<ChangedFile>, String> {
    if base.starts_with('-') {
        return Err(format!("invalid base_ref '{base}'"));
    }
    let inside = git(root, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| format!("not a git work tree: {}", root.display()))?;
    if inside.trim() != "true" {
        return Err(format!("not a git work tree: {}", root.display()));
    }
    let diff = git(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "-U0",
            base,
            "--",
        ],
    )?;
    Ok(parse_zero_context_diff(&diff))
}

/// Port of CRG `incremental.get_changed_files` (git only, non-strict): paths under `root`,
/// relative to it, changed against `base` plus untracked, non-ignored files. Both paths of a
/// rename are listed. When git cannot diff against `base` (unresolved ref, as `HEAD~1` in a
/// one-commit repo) or the diff is empty, falls back to `git status` (staged, unstaged and
/// untracked). An option-like or malformed `base`, or a failing `git`, gives an empty list.
/// Unlike the CRG, files written by `codegraph init` are not left out of the untracked set.
pub fn changed_paths_with_untracked(root: &Path, base: &str) -> Vec<String> {
    let safe_ref = !base.is_empty()
        && !base.starts_with('-')
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.~^/@{}-".contains(c));
    if !safe_ref {
        return Vec::new();
    }
    let diff = match git_bytes(
        root,
        &["diff", "--relative", "--name-status", "-z", base, "--", "."],
    ) {
        Some(Ok(out)) => out,
        Some(Err(())) => return staged_and_unstaged(root),
        None => return Vec::new(),
    };
    let changed = decode_name_status(&diff);
    if changed.is_empty() {
        return staged_and_unstaged(root);
    }
    let untracked = match git_bytes(root, &["ls-files", "--others", "--exclude-standard", "-z"]) {
        Some(Ok(out)) => split_nul(&out),
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    changed
        .into_iter()
        .chain(untracked)
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// CRG `get_staged_and_unstaged`: `git status --porcelain=v1 -z --untracked-files=all`,
/// keeping the paths under `root` relative to it (a rename lists only its destination).
fn staged_and_unstaged(root: &Path) -> Vec<String> {
    let Some(Ok(out)) = git_bytes(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
    ) else {
        return Vec::new();
    };
    let prefix = match git_bytes(root, &["rev-parse", "--show-prefix"]) {
        Some(Ok(p)) => String::from_utf8_lossy(&p).trim().to_string(),
        _ => String::new(),
    };
    let records: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < records.len() {
        let record = records[i];
        if record.len() > 3 {
            let status = &record[..2];
            let path = String::from_utf8_lossy(&record[3..]).into_owned();
            if let Some(rel) = path.strip_prefix(prefix.as_str()) {
                files.push(rel.to_string());
            }
            if status.contains(&b'R') || status.contains(&b'C') {
                i += 1;
            }
        }
        i += 1;
    }
    files
}

/// CRG `_decode_name_status_paths`: every path of `git diff --name-status -z`, both sides of a
/// rename or copy, first occurrence kept.
fn decode_name_status(output: &[u8]) -> Vec<String> {
    let fields = split_nul(output);
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let width = if fields[i].starts_with(['R', 'C']) {
            3
        } else {
            2
        };
        for path in fields
            .iter()
            .take((i + width).min(fields.len()))
            .skip(i + 1)
        {
            if seen.insert(path.clone()) {
                paths.push(path.clone());
            }
        }
        i += width;
    }
    paths
}

fn split_nul(output: &[u8]) -> Vec<String> {
    output
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect()
}

/// Runs git in `root`: `None` when git cannot be started, `Some(Err)` on a non-zero exit.
fn git_bytes(root: &Path, args: &[&str]) -> Option<Result<Vec<u8>, ()>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    Some(if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(())
    })
}

const CHURN_BUDGET: Duration = Duration::from_secs(5);
const CHURN_CACHE_MAX_ENTRIES: usize = 32;
/// How long a git timeout is remembered before churn is tried again. A long-lived MCP server
/// would otherwise lose churn for good after one stall (cold disk cache, load spike).
const CHURN_TIMEOUT_RETRY: Duration = Duration::from_secs(5 * 60);

/// Process-wide churn state: results keyed by (root, HEAD), and when each root's git last timed
/// out. Only a timeout is remembered, and only for [`CHURN_TIMEOUT_RETRY`]: no commits or a
/// missing `git` fail fast and may recover.
#[derive(Default)]
struct ChurnState {
    entries: HashMap<(PathBuf, String), HashMap<String, u32>>,
    timed_out: HashMap<PathBuf, Instant>,
    #[cfg(test)]
    log_runs: HashMap<PathBuf, usize>,
}

static CHURN: LazyLock<Mutex<ChurnState>> = LazyLock::new(Mutex::default);

fn churn_state() -> std::sync::MutexGuard<'static, ChurnState> {
    CHURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Forgets every cached churn result and remembered timeout (tests, long-lived processes).
pub fn clear_churn_cache() {
    let mut state = churn_state();
    state.entries.clear();
    state.timed_out.clear();
}

#[cfg(test)]
fn forget_root(root: &Path) {
    let mut state = churn_state();
    state.entries.retain(|(r, _), _| r != root);
    state.timed_out.remove(root);
}

#[cfg(test)]
fn is_timed_out(root: &Path) -> bool {
    churn_state().timed_out.contains_key(root)
}

#[cfg(test)]
fn mark_timed_out_at(root: &Path, at: Instant) {
    churn_state().timed_out.insert(root.to_path_buf(), at);
}

#[cfg(test)]
fn git_log_runs(root: &Path) -> usize {
    churn_state().log_runs.get(root).copied().unwrap_or(0)
}

enum GitFailure {
    Timeout,
    Failed,
}

/// Runs `<program> -C root <args>` (`git`; tests substitute a slow script) within `budget`; the reason for a failure goes to the debug log.
async fn run_git(
    program: &str,
    root: &Path,
    args: &[&str],
    budget: Duration,
) -> Result<Vec<u8>, GitFailure> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg("-C")
        .arg(root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // Churn is optional (`churn_status: "unavailable"`); keep the reason in the log.
    match tokio::time::timeout(budget, cmd.output()).await {
        Err(_) => {
            tracing::debug!("churn unavailable: git timed out after {budget:?}");
            Err(GitFailure::Timeout)
        }
        Ok(Err(error)) => {
            tracing::debug!("churn unavailable: failed to run git: {error}");
            Err(GitFailure::Failed)
        }
        Ok(Ok(output)) if !output.status.success() => {
            tracing::debug!(
                "churn unavailable: git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Err(GitFailure::Failed)
        }
        Ok(Ok(output)) => Ok(output.stdout),
    }
}

/// Commits per file over the last 90 days (at most 2000 commits, 5 s budget), from one
/// `git log` run in `root`, cached per (root, HEAD). Keys are the paths relative to `root` and
/// the same paths joined to `root`, so a node's stored path (relative or absolute) finds its
/// count. `None` when git fails, times out or the repository has no commits; a timeout is
/// remembered for five minutes (or until [`clear_churn_cache`]).
pub async fn file_churn(root: &Path) -> Option<HashMap<String, u32>> {
    file_churn_using("git", root, CHURN_BUDGET).await
}

async fn file_churn_using(
    program: &str,
    root: &Path,
    budget: Duration,
) -> Option<HashMap<String, u32>> {
    {
        let mut state = churn_state();
        match state.timed_out.get(root) {
            Some(at) if at.elapsed() < CHURN_TIMEOUT_RETRY => return None,
            Some(_) => {
                state.timed_out.remove(root);
            }
            None => {}
        }
    }
    let remember_timeout = |failure: GitFailure| {
        if matches!(failure, GitFailure::Timeout) {
            churn_state()
                .timed_out
                .insert(root.to_path_buf(), Instant::now());
        }
    };
    let head = match run_git(program, root, &["rev-parse", "HEAD"], budget).await {
        Ok(out) => String::from_utf8_lossy(&out).trim().to_string(),
        Err(failure) => {
            remember_timeout(failure);
            return None;
        }
    };
    if head.is_empty() {
        return None;
    }
    let key = (root.to_path_buf(), head);
    if let Some(hit) = churn_state().entries.get(&key) {
        return Some(hit.clone());
    }
    #[cfg(test)]
    {
        *churn_state()
            .log_runs
            .entry(root.to_path_buf())
            .or_default() += 1;
    }
    let stdout = match run_git(
        program,
        root,
        &[
            "-c",
            "core.quotePath=false",
            "log",
            "--since=90.days.ago",
            "--max-count=2000",
            "--no-renames",
            "--relative",
            "--name-only",
            "--format=",
            "-z",
            "--",
        ],
        budget,
    )
    .await
    {
        Ok(out) => out,
        Err(failure) => {
            remember_timeout(failure);
            return None;
        }
    };
    let text = String::from_utf8_lossy(&stdout);
    // A node's stored path joins the root the project was indexed under, which can be the
    // canonical one or a symlink to it; cover both.
    let mut roots = vec![root.to_path_buf()];
    if let Ok(canonical) = root.canonicalize()
        && canonical != root
    {
        roots.push(canonical);
    }
    let mut counts: HashMap<String, u32> = HashMap::new();
    for path in text.split('\0').map(|p| p.trim_matches('\n')) {
        if path.is_empty() {
            continue;
        }
        *counts.entry(path.to_string()).or_default() += 1;
        for base in &roots {
            *counts
                .entry(base.join(path).to_string_lossy().into_owned())
                .or_default() += 1;
        }
    }
    let mut state = churn_state();
    if state.entries.len() >= CHURN_CACHE_MAX_ENTRIES {
        state.entries.clear();
    }
    state.entries.insert(key, counts.clone());
    Some(counts)
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hunks_per_file_and_skips_deleted_files() {
        let diff = "\
diff --git a/src/a.py b/src/a.py
--- a/src/a.py
+++ b/src/a.py
@@ -3 +3 @@ def f():
-old
+new
@@ -10,0 +11,3 @@
+x
+y
+z
@@ -20,2 +19,0 @@
-gone
-gone2
diff --git a/gone.py b/gone.py
--- a/gone.py
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
";
        let files = parse_zero_context_diff(diff);
        assert_eq!(
            files,
            vec![ChangedFile {
                path: "src/a.py".to_string(),
                lines: vec![(3, 3), (11, 13), (19, 19)],
            }]
        );
    }

    #[test]
    fn rejects_non_repository_and_option_like_base() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            changed_files(dir.path(), "HEAD")
                .unwrap_err()
                .contains("not a git work tree")
        );
        assert!(changed_files(dir.path(), "--output=/tmp/x").is_err());
    }

    #[test]
    fn reports_lines_changed_since_base() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q"]);
        std::fs::write(root.join("m.py"), "a\nb\nc\n").unwrap();
        run(&["add", "m.py"]);
        run(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "base",
        ]);
        std::fs::write(root.join("m.py"), "a\nB\nc\nd\n").unwrap();

        let files = changed_files(root, "HEAD").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "m.py");
        assert_eq!(files[0].lines, vec![(2, 2), (4, 4)]);
    }

    #[tokio::test]
    async fn churn_counts_commits_per_file_or_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(file_churn(root).await, None);
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q"]);
        // A repository without commits has no history to read.
        assert_eq!(file_churn(root).await, None);
        for (i, files) in [&["a.py", "b.py"][..], &["a.py"][..]].iter().enumerate() {
            for f in *files {
                std::fs::write(root.join(f), format!("{i}\n")).unwrap();
                run(&["add", f]);
            }
            run(&[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "-m",
                "c",
            ]);
        }
        let churn = file_churn(root).await.unwrap();
        assert_eq!(churn.get("a.py"), Some(&2));
        assert_eq!(churn.get("b.py"), Some(&1));
        let abs = root.join("a.py").to_string_lossy().into_owned();
        assert_eq!(churn.get(&abs), Some(&2));
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_ok(dir.path(), &["init", "-q"]);
        dir
    }

    fn commit_file(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), format!("{name}\n{}", rand_suffix())).unwrap();
        git_ok(dir, &["add", "."]);
        git_ok(dir, &["commit", "-q", "-m", name]);
    }

    #[test]
    fn changed_paths_follow_crg_get_changed_files() {
        let dir = repo();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        commit_file(dir.path(), "a.py");
        commit_file(dir.path(), "sub/s.py");
        commit_file(dir.path(), "keep.py");
        git_ok(dir.path(), &["mv", "a.py", "b.py"]);
        std::fs::write(dir.path().join("new.py"), "n\n").unwrap();
        std::fs::write(dir.path().join("sub/u.py"), "u\n").unwrap();
        std::fs::write(dir.path().join("sub/s.py"), "edited\n").unwrap();

        // A rename lists both paths; untracked files follow the diff.
        let all = changed_paths_with_untracked(dir.path(), "HEAD");
        assert_eq!(all, ["a.py", "b.py", "sub/s.py", "new.py", "sub/u.py"]);
        // A subdirectory root sees only its own files, relative to it.
        let sub = changed_paths_with_untracked(&dir.path().join("sub"), "HEAD");
        assert_eq!(sub, ["s.py", "u.py"]);
        // An unresolved base falls back to `git status` (rename: destination only).
        let mut status = changed_paths_with_untracked(dir.path(), "no-such-ref");
        status.sort();
        assert_eq!(status, ["b.py", "new.py", "sub/s.py", "sub/u.py"]);
        // Option-like or malformed bases and non-repositories give nothing.
        assert!(changed_paths_with_untracked(dir.path(), "--cached").is_empty());
        assert!(changed_paths_with_untracked(dir.path(), "HEAD; rm").is_empty());
        let plain = tempfile::tempdir().unwrap();
        std::fs::write(plain.path().join("x.py"), "x\n").unwrap();
        assert!(changed_paths_with_untracked(plain.path(), "HEAD").is_empty());
    }

    fn rand_suffix() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    #[tokio::test]
    async fn churn_is_cached_per_head() {
        let dir = repo();
        commit_file(dir.path(), "a.py");
        let first = file_churn(dir.path()).await.unwrap();
        let second = file_churn(dir.path()).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(first["a.py"], 1);
        assert_eq!(git_log_runs(dir.path()), 1);

        commit_file(dir.path(), "b.py");
        let third = file_churn(dir.path()).await.unwrap();
        assert_eq!(git_log_runs(dir.path()), 2);
        assert_eq!(third["b.py"], 1);
    }

    #[tokio::test]
    async fn two_repositories_do_not_share_entries() {
        let (one, two) = (repo(), repo());
        commit_file(one.path(), "only_one.py");
        commit_file(two.path(), "only_two.py");
        let a = file_churn(one.path()).await.unwrap();
        let b = file_churn(two.path()).await.unwrap();
        assert!(a.contains_key("only_one.py") && !a.contains_key("only_two.py"));
        assert!(b.contains_key("only_two.py") && !b.contains_key("only_one.py"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_is_remembered_and_cleared() {
        use std::os::unix::fs::PermissionsExt;
        let dir = repo();
        commit_file(dir.path(), "a.py");
        let slow = tempfile::tempdir().unwrap();
        let script = slow.path().join("slow-git");
        std::fs::write(&script, "#!/bin/sh\nsleep 5\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Executing a just-written file can fail with ETXTBSY while a parallel test forks;
        // that is a plain failure, not a timeout, so retry until the timeout is recorded.
        let started = std::time::Instant::now();
        for _ in 0..20 {
            let result = file_churn_using(
                script.to_str().unwrap(),
                dir.path(),
                Duration::from_millis(100),
            )
            .await;
            assert!(result.is_none());
            if is_timed_out(dir.path()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(is_timed_out(dir.path()), "timeout was never recorded");
        assert!(started.elapsed() < Duration::from_secs(10));

        // Remembered: the real git is not tried and no git log runs.
        assert!(file_churn(dir.path()).await.is_none());
        assert_eq!(git_log_runs(dir.path()), 0);

        forget_root(dir.path());
        assert!(file_churn(dir.path()).await.is_some());
    }

    #[tokio::test]
    async fn remembered_timeout_expires_after_the_retry_window() {
        let dir = repo();
        commit_file(dir.path(), "a.py");

        mark_timed_out_at(dir.path(), std::time::Instant::now());
        assert!(file_churn(dir.path()).await.is_none());
        assert!(is_timed_out(dir.path()));

        let long_ago = std::time::Instant::now()
            .checked_sub(CHURN_TIMEOUT_RETRY + Duration::from_secs(1))
            .expect("monotonic clock is older than the retry window");
        mark_timed_out_at(dir.path(), long_ago);
        assert_eq!(file_churn(dir.path()).await.unwrap()["a.py"], 1);
        assert!(!is_timed_out(dir.path()));
    }

    #[tokio::test]
    async fn repository_without_commits_recovers_after_first_commit() {
        let dir = repo();
        assert!(file_churn(dir.path()).await.is_none());
        commit_file(dir.path(), "a.py");
        assert_eq!(file_churn(dir.path()).await.unwrap()["a.py"], 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn churn_keys_cover_symlinked_roots() {
        let dir = repo();
        commit_file(dir.path(), "a.py");
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let canonical = dir.path().canonicalize().unwrap();

        let counts = file_churn(&link).await.unwrap();
        for key in [
            "a.py".to_string(),
            link.join("a.py").to_string_lossy().into_owned(),
            canonical.join("a.py").to_string_lossy().into_owned(),
        ] {
            assert_eq!(counts.get(&key), Some(&1), "missing key {key}");
        }
    }
}
