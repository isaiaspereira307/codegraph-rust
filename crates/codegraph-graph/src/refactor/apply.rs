// ABOUTME: apply_refactor, ported from code-review-graph refactor.py `_apply_file_edits`
// ABOUTME: and `apply_refactor`: exact per-column replacements with dry run and path safety.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use super::difflib;
use super::pending::{self, PendingRefactor};
use super::rename::word_match_cols;

/// Default cap of returned diffs, applied by the `apply_refactor` tool.
pub const DEFAULT_MAX_DIFF_FILES: i64 = 25;
/// Hard ceiling of `max_diff_files`, applied by the `apply_refactor` tool.
pub const MAX_DIFF_FILES_CAP: i64 = 150;

/// The result of applying (or dry-running) a preview, matching the CRG's
/// response dict exactly: `status`, `applied`, `edits_applied`,
/// `files_modified`; the dry run adds `dry_run`, `would_modify` and `diffs`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApplyResult {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `Some(true)` only on the dry-run path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    /// CRG `edits_applied`: edits applied on the write path, or that a dry
    /// run would apply.
    pub edits_applied: usize,
    /// CRG `applied`: the write path's count; the CRG reports `0` on a dry
    /// run and puts the would-be count in `edits_applied`.
    pub applied: usize,
    /// Files a real apply wrote, sorted; empty on a dry run.
    pub files_modified: Vec<String>,
    /// Files that would change on a dry run, sorted; absent on a write.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub would_modify: Option<Vec<String>>,
    /// CRG `diffs`: map of file path to unified diff string, `a/<file>` /
    /// `b/<file>` headers exactly like `difflib.unified_diff`; dry run only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diffs: Option<BTreeMap<String, String>>,
    /// Edits that no longer match their file (CRG `edits_skipped`), present
    /// only when some were skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits_skipped: Option<usize>,
    /// Rust-only: `max_diff_files` cut the diffs map (never the applied
    /// edits); the CRG has no `max_diff_files` parameter.
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

/// One edit as the preview stored it in `refactors.db`.
#[derive(Debug, Clone, serde::Deserialize)]
struct StoredEdit {
    file: String,
    line: i64,
    #[serde(default)]
    column: Option<i64>,
    #[serde(default)]
    old: String,
    #[serde(default)]
    new: String,
    #[serde(default)]
    #[allow(dead_code)]
    site: String,
    #[serde(default)]
    #[allow(dead_code)]
    confidence: String,
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `Path.resolve()` with Python's `strict=False`: canonicalize the longest
/// existing prefix (so symlinks in it, like macOS `/var` -> `/private/var`,
/// resolve the same way as the canonical repo root), then append the missing
/// tail normalized lexically (the CRG's resolve keeps `..` out without failing
/// on a missing tail).
fn resolve_loose(path: &Path) -> std::path::PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    let (mut out, tail) = path
        .ancestors()
        .skip(1)
        .find_map(|ancestor| {
            let base = ancestor.canonicalize().ok()?;
            let tail = path.strip_prefix(ancestor).ok()?;
            Some((base, tail))
        })
        .unwrap_or((std::path::PathBuf::new(), path));
    for component in tail.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn open_pending_db(root: &Path) -> anyhow::Result<Connection> {
    pending::open_pending(root)
        .map_err(|e| anyhow::anyhow!("apply_refactor: could not open pending previews: {e}"))
}

/// Apply a previously previewed refactoring to source files.
///
/// Validates the refactor_id, checks expiry, ensures all edit paths are
/// within the repo root, then performs exact string replacements on the
/// target files. `dry_run` computes the would-be changes and returns a
/// unified diff per affected file, but does NOT write anything to disk, and
/// the `refactor_id` is preserved so the same preview can be committed
/// afterwards via a second call without `dry_run` (#176).
pub fn apply_refactor(
    root: &Path,
    refactor_id: &str,
    dry_run: bool,
    max_diff_files: i64,
) -> anyhow::Result<ApplyResult> {
    let repo_root = root
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("apply_refactor: could not resolve the repo root: {e}"))?;
    let conn = open_pending_db(root)?;

    pending::cleanup_expired(&conn, now_seconds(), pending::TTL_SECONDS)
        .map_err(|e| anyhow::anyhow!("apply_refactor: cleanup failed: {e}"))?;
    let Some(preview) = pending::load_pending(&conn, refactor_id)
        .map_err(|e| anyhow::anyhow!("apply_refactor: could not read the preview: {e}"))?
    else {
        tracing::warn!("apply_refactor: unknown or expired refactor_id {refactor_id}");
        return Err(anyhow::anyhow!(
            "Refactor '{refactor_id}' not found or expired."
        ));
    };

    // Check expiry explicitly (mirrors the CRG's second check; the cleanup
    // above removed strictly older previews already).
    let age = now_seconds() - preview.created_at;
    if age > pending::TTL_SECONDS {
        let _ = pending::delete_pending(&conn, refactor_id);
        tracing::warn!("apply_refactor: refactor {refactor_id} expired ({age}s old)");
        return Err(anyhow::anyhow!("Refactor '{refactor_id}' has expired."));
    }

    let edits: Vec<StoredEdit> = serde_json::from_str(&preview.edits)
        .map_err(|e| anyhow::anyhow!("apply_refactor: corrupt preview {refactor_id}: {e}"))?;
    if edits.is_empty() {
        return Ok(empty_result(dry_run));
    }

    // --- Path traversal validation ---
    // The CRG spares files behind followed symlinked folders (`followed_files`);
    // the Rust indexer never follows links, so there is no followed set here:
    // every edit path must resolve inside the canonical repo root.
    for edit in &edits {
        let resolved = resolve_loose(Path::new(&edit.file));
        if !resolved.starts_with(&repo_root) {
            tracing::error!(
                "apply_refactor: path traversal blocked for {} (repo_root={})",
                edit.file,
                repo_root.display()
            );
            return Err(anyhow::anyhow!(
                "Edit path '{}' is outside repo root.",
                edit.file
            ));
        }
    }

    // --- Compute new content for every edit (shared by dry-run and write) ---
    // Edits are grouped by file so multiple edits to the same file apply
    // sequentially against the updated content rather than stomping each
    // other. Dry-run and write modes share this computation.
    let mut edits_by_file: BTreeMap<String, Vec<StoredEdit>> = BTreeMap::new();
    for edit in &edits {
        edits_by_file
            .entry(edit.file.clone())
            .or_default()
            .push(edit.clone());
    }

    // file -> (original, new content, applied count, had BOM)
    let mut planned: BTreeMap<String, (String, String, usize, bool)> = BTreeMap::new();
    let mut edits_skipped = 0usize;
    for (file, file_edits) in &edits_by_file {
        let file_path = Path::new(file);
        if !file_path.is_file() {
            tracing::warn!("apply_refactor: file not found: {file}");
            edits_skipped += file_edits.len();
            continue;
        }
        let bytes = match std::fs::read(file_path) {
            Ok(bytes) => bytes,
            Err(exc) => {
                tracing::warn!("apply_refactor: could not read {file}: {exc}");
                edits_skipped += file_edits.len();
                continue;
            }
        };
        // A file that is not UTF-8 is never rewritten: decoding it with
        // replacement characters and writing it back would corrupt every
        // byte that did not decode.
        let Ok(text) = String::from_utf8(bytes) else {
            tracing::warn!("apply_refactor: {file} is not UTF-8; not rewritten");
            edits_skipped += file_edits.len();
            continue;
        };
        let (original, had_bom) = match text.strip_prefix('\u{feff}') {
            Some(stripped) => (stripped.to_string(), true),
            None => (text, false),
        };
        let (content, applied, skipped) = apply_file_edits(&original, file_edits);
        edits_skipped += skipped;
        if skipped > 0 {
            tracing::warn!("apply_refactor: {skipped} edit(s) in {file} no longer match the file");
        }
        if applied > 0 {
            planned.insert(file.clone(), (original, content, applied, had_bom));
        }
    }

    let edits_skipped_field = if edits_skipped > 0 {
        Some(edits_skipped)
    } else {
        None
    };

    // --- Dry-run path: return diffs, no writes ---
    if dry_run {
        // The pending refactor is NOT consumed: the user commits via a second
        // call with dry_run=false. Only the diffs map is cut, never the
        // applied edits.
        let total_edits: usize = planned.values().map(|(_, _, count, _)| count).sum();
        let mut files: Vec<&String> = planned.keys().collect();
        files.sort();
        let limit = max_diff_files.max(0) as usize;
        let truncated = files.len() > limit;
        let mut diffs = BTreeMap::new();
        for file in files.into_iter().take(limit) {
            let (original, new_content, _, _) = &planned[file.as_str()];
            diffs.insert(
                file.clone(),
                difflib::unified_diff(
                    &difflib::lines_with_ends(original),
                    &difflib::lines_with_ends(new_content),
                    format!("a/{file}"),
                    format!("b/{file}"),
                    3,
                ),
            );
        }
        tracing::info!(
            "apply_refactor: dry-run {refactor_id} — {total_edits} edits would be applied to {} files",
            planned.len()
        );
        return Ok(ApplyResult {
            status: "ok".to_string(),
            error: None,
            dry_run: Some(true),
            edits_applied: total_edits,
            applied: 0,
            files_modified: Vec::new(),
            would_modify: Some(planned.keys().cloned().collect()),
            diffs: Some(diffs),
            edits_skipped: edits_skipped_field,
            truncated,
        });
    }

    // --- Real-write path: write the pre-computed new content ---
    let mut files_modified: Vec<String> = Vec::new();
    let mut edits_applied = 0usize;
    for (file, (_, new_content, count, had_bom)) in planned {
        let file_path = Path::new(file.as_str());
        // Bytes, not text mode: text mode would turn CRLF into LF.
        let mut payload = String::new();
        if had_bom {
            payload.push('\u{feff}');
        }
        payload.push_str(&new_content);
        match std::fs::write(file_path, payload.into_bytes()) {
            Ok(()) => {
                edits_applied += count;
                files_modified.push(file.clone());
                tracing::info!(
                    "apply_refactor: applied {count} edit(s) to {}",
                    file_path.display()
                );
            }
            Err(exc) => {
                tracing::error!(
                    "apply_refactor: could not write {}: {exc}",
                    file_path.display()
                );
            }
        }
    }
    files_modified.sort();

    // The preview is consumed after a real apply.
    let _ = pending::delete_pending(&conn, refactor_id);

    tracing::info!("apply_refactor: completed {refactor_id} — {edits_applied} edits applied");
    Ok(ApplyResult {
        status: "ok".to_string(),
        error: None,
        dry_run: None,
        edits_applied,
        applied: edits_applied,
        files_modified,
        would_modify: None,
        diffs: None,
        edits_skipped: edits_skipped_field,
        truncated: false,
    })
}

fn empty_result(dry_run: bool) -> ApplyResult {
    if dry_run {
        ApplyResult {
            status: "ok".to_string(),
            error: None,
            dry_run: Some(true),
            edits_applied: 0,
            applied: 0,
            files_modified: Vec::new(),
            would_modify: Some(Vec::new()),
            diffs: Some(BTreeMap::new()),
            edits_skipped: None,
            truncated: false,
        }
    } else {
        ApplyResult {
            status: "ok".to_string(),
            error: None,
            dry_run: None,
            edits_applied: 0,
            applied: 0,
            files_modified: Vec::new(),
            would_modify: None,
            diffs: None,
            edits_skipped: None,
            truncated: false,
        }
    }
}

/// Apply one file's rename edits; return `(new_text, applied, skipped)`.
///
/// An edit with a `column` replaces the old name at exactly that place and is
/// skipped if the file no longer has it there. An edit without one (a preview
/// of a file that could not be read) takes the first whole-word match on its
/// line that no other edit claimed. Nothing is ever replaced outside the
/// edit's own line, and never inside a longer identifier. Every edit is
/// located against the original text and the replacements are made right to
/// left, so edits on one line cannot shift each other.
fn apply_file_edits(text: &str, edits: &[StoredEdit]) -> (String, usize, usize) {
    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut claimed: HashMap<(usize, usize), (String, String)> = HashMap::new();
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let mut ordered: Vec<&StoredEdit> = edits.iter().collect();
    // Edits with a column go first: the whole-word fallback must not steal
    // their place.
    ordered.sort_by_key(|edit| edit.column.is_none());
    for edit in ordered {
        let old_text = &edit.old;
        let new_text = &edit.new;
        if edit.line <= 0 || old_text.is_empty() {
            skipped += 1;
            continue;
        }
        let index = (edit.line - 1) as usize;
        if index >= lines.len() {
            skipped += 1;
            continue;
        }
        let line = &lines[index];
        let mut start: Option<usize> = None;
        if let Some(column) = edit.column {
            if column >= 1 {
                let candidate = (column - 1) as usize;
                // The match anchors at the candidate; the left boundary still
                // sees the character before it, so a longer identifier cannot
                // match.
                if word_match_cols(line, old_text, candidate)
                    .iter()
                    .any(|(col, _)| *col == candidate)
                {
                    start = Some(candidate);
                }
            }
        } else {
            start = word_match_cols(line, old_text, 0)
                .into_iter()
                .find(|(col, _)| !claimed.contains_key(&(index, *col)))
                .map(|(col, _)| col);
        }
        let Some(start) = start else {
            skipped += 1;
            continue;
        };
        if claimed.contains_key(&(index, start)) {
            // The same place twice: one replacement.
            continue;
        }
        claimed.insert((index, start), (old_text.clone(), new_text.clone()));
        applied += 1;
    }

    let mut by_line: HashMap<usize, Vec<(usize, String, String)>> = HashMap::new();
    for ((index, start), (old_text, new_text)) in claimed {
        by_line
            .entry(index)
            .or_default()
            .push((start, old_text, new_text));
    }
    let mut new_lines = lines;
    for (index, replacements) in by_line {
        let line = new_lines[index].clone();
        let chars: Vec<char> = line.chars().collect();
        let mut replacements: Vec<(usize, usize, String)> = replacements
            .into_iter()
            .map(|(start, old_text, new_text)| (start, old_text.chars().count(), new_text))
            .collect();
        replacements.sort_by_key(|(start, _, _)| *start);
        let mut out = String::new();
        let mut pos = 0usize;
        for (start, old_len, new_text) in replacements {
            out.extend(chars[pos..start].iter());
            out.push_str(&new_text);
            pos = start + old_len;
        }
        out.extend(chars[pos..].iter());
        new_lines[index] = out;
    }
    (new_lines.join("\n"), applied, skipped)
}

/// Convenience for callers that already hold the pending connection (tests,
/// the executor's cleanup step).
pub fn load_preview(
    conn: &Connection,
    refactor_id: &str,
) -> anyhow::Result<Option<PendingRefactor>> {
    pending::load_pending(conn, refactor_id)
        .map_err(|e| anyhow::anyhow!("apply_refactor: could not read the preview: {e}"))
}
