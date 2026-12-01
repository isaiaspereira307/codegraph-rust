// ABOUTME: Rename preview, ported from code-review-graph refactor.py `rename_preview`.
// ABOUTME: Python/JS/TS are scanned with tree-sitter; other languages use the graph's lines.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::bytes::Regex as BytesRegex;
use rusqlite::Connection;
use serde::Serialize;
use tree_sitter::{Node, Tree};

use super::pending::{self, PendingRefactor};
use crate::analysis::sanitize_name;

/// One exact place to rename, as the CRG stores it: a 1-based line, a 1-based
/// character `column` (absent when the file could not be read), the `site`
/// kind and the exact replacement text (`new` differs from the plain new name
/// only for JS shorthand properties, `{ name }` -> `{ name: new }`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenameEdit {
    pub file: String,
    pub line: i64,
    /// 1-based character column. `None` only when the file could not be read
    /// and the edit keeps the graph's line without a column (CRG parity).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<i64>,
    pub old: String,
    pub new: String,
    pub site: String,
    pub confidence: String,
}

/// The preview produced by `refactor(mode=rename)` and consumed by
/// `apply_refactor`. Field names and semantics match the CRG dict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenamePreview {
    pub refactor_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub old_name: String,
    pub new_name: String,
    pub qualified_name: String,
    pub edits: Vec<RenameEdit>,
    /// `{"high": n, "medium": n, "low": n}` as the CRG builds it.
    pub stats: serde_json::Value,
    /// Epoch seconds the preview was created.
    pub created_at: i64,
}

// ---------------------------------------------------------------------------
// Constants shared with refactor.py
// ---------------------------------------------------------------------------

/// Lines searched below a definition's start for its name (decorators and
/// annotations can start a definition above the line that names it).
const DEF_SEARCH_LINES: i64 = 20;

const PY_SUFFIXES: [&str; 3] = [".py", ".pyi", ".pyw"];
const PY_MODULE_ENDINGS: [&str; 5] = [".py", ".pyi", ".pyw", "/__init__.py", "/__init__.pyi"];

const CLAIMED_ENDPOINT_KEY: &str = "claimed_endpoint";

static STAR_IMPORT_RE: LazyLock<BytesRegex> =
    LazyLock::new(|| BytesRegex::new(r"\bimport\s+\*").unwrap());

static JS_FAMILY: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| HashSet::from(["javascript", "typescript", "tsx"]));

fn is_py_path(path: &str) -> bool {
    PY_SUFFIXES.iter().any(|s| path.ends_with(s))
}

fn in_js_family(language: &str) -> bool {
    JS_FAMILY.contains(language)
}

/// Edge-language compatibility, mirroring `_compatible_edge_languages` in the
/// CRG (JS/TS/TSX form one family; everything else matches itself exactly).
fn compatible_edge_languages(language: &str) -> Option<Vec<String>> {
    if language.is_empty() {
        return None;
    }
    let normalized = language.to_ascii_lowercase();
    if in_js_family(&normalized) {
        return Some(
            ["javascript", "typescript", "tsx"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        );
    }
    Some(vec![language.to_string()])
}

fn normalize_file_path(path: &str) -> String {
    if path.contains('\\') {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Whole-word matching (a regex with `(?<![\w$])` lookbehind is not available
// in the Rust regex crate, so the boundary test is done by hand on chars).
// ---------------------------------------------------------------------------

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Byte offsets and char columns of every whole-word occurrence of `name` in
/// `text`, starting the search at `from_char` (a 0-based char column). The
/// boundary rules mirror `_ident_pattern`: a side of the match is checked
/// against `[\w$]` only when the corresponding end of *name* is itself a word
/// character.
pub(crate) fn word_match_cols(text: &str, name: &str, from_char: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let Some(first) = name.chars().next() else {
        return out;
    };
    let check_left = is_word_char(first);
    let check_right = name.chars().last().is_some_and(is_word_char);
    let name_bytes = name.as_bytes();
    let text_bytes = text.as_bytes();
    let mut char_index = 0usize;
    let mut byte_index = 0usize;
    let mut offsets: Vec<(usize, usize)> = Vec::new();
    while byte_index < text_bytes.len() {
        offsets.push((char_index, byte_index));
        let width = text[byte_index..].chars().next().map_or(1, char::len_utf8);
        byte_index += width;
        char_index += 1;
    }
    for (char_col, byte) in offsets {
        if char_col < from_char {
            continue;
        }
        let end = byte + name_bytes.len();
        if end > text_bytes.len() {
            break;
        }
        if !text.is_char_boundary(byte) || !text.is_char_boundary(end) {
            continue;
        }
        if &text_bytes[byte..end] != name_bytes {
            continue;
        }
        let left_ok = !check_left
            || text[..byte]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word_char(c));
        let right_ok = !check_right || text[end..].chars().next().is_none_or(|c| !is_word_char(c));
        if left_ok && right_ok {
            out.push((char_col, byte));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Language detection and tree-sitter grammars
// ---------------------------------------------------------------------------

/// Extension map, mirroring `CodeParser.detect_language` for the languages the
/// preview needs grammars for. Languages outside this table fall back to the
/// whole-word lexical match (as the CRG does when it has no grammar either).
fn language_for(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if name.ends_with(".blade.php") {
        return Some("blade");
    }
    let suffix = match name.rfind('.') {
        Some(i) => &name[i..],
        None => "",
    };
    match suffix {
        ".py" | ".pyi" | ".pyw" => Some("python"),
        ".js" | ".jsx" | ".mjs" | ".cjs" => Some("javascript"),
        ".ts" | ".mts" | ".cts" => Some("typescript"),
        ".tsx" => Some("tsx"),
        ".vue" => Some("vue"),
        ".go" => Some("go"),
        ".rs" => Some("rust"),
        ".java" => Some("java"),
        _ => None,
    }
}

fn grammar_for(language: &str) -> Option<tree_sitter::Language> {
    match language {
        "python" => Some(tree_sitter_python::LANGUAGE.into()),
        "javascript" => Some(tree_sitter_javascript::LANGUAGE.into()),
        "typescript" => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        "tsx" => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        "go" => Some(tree_sitter_go::LANGUAGE.into()),
        "rust" => Some(tree_sitter_rust::LANGUAGE.into()),
        "java" => Some(tree_sitter_java::LANGUAGE.into()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Sources: files read at most once per preview
// ---------------------------------------------------------------------------

/// One file as a rename preview sees it, read once.
///
/// Lines are split on `\n` only, so a CRLF line keeps its `\r` and line
/// numbers agree with the parsers. Columns are computed in characters.
struct Source {
    path: String,
    text: String,
    lines: Vec<String>,
    data: Vec<u8>,
}

impl Source {
    /// Decodes the file as UTF-8, stripping a leading BOM like
    /// `_decode_source`; a non-UTF-8 file is never rewritten, so it reads as
    /// `None` and the edit keeps only the graph's line.
    fn open(path: &str) -> Option<Source> {
        let bytes = std::fs::read(path).ok()?;
        let mut text = String::from_utf8(bytes).ok()?;
        if text.starts_with('\u{feff}') {
            text.remove(0);
        }
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let data = text.clone().into_bytes();
        Some(Source {
            path: path.to_string(),
            text,
            lines,
            data,
        })
    }

    fn line(&self, lineno: i64) -> &str {
        if lineno >= 1 && lineno <= self.lines.len() as i64 {
            &self.lines[(lineno - 1) as usize]
        } else {
            ""
        }
    }

    /// Character column of a UTF-8 byte column on `lineno`.
    ///
    /// A byte column that ends inside a multi-byte character counts the
    /// partial character once (a U+FFFD in the CRG's `errors="replace"`).
    fn char_col(&self, lineno: i64, byte_col: usize) -> i64 {
        let line = self.line(lineno);
        let end = byte_col.min(line.len());
        let mut chars = 0i64;
        let mut pos = 0usize;
        for c in line.chars() {
            if pos >= end {
                break;
            }
            pos += c.len_utf8();
            chars += 1;
            if pos > end {
                break;
            }
        }
        chars
    }
}

/// Files read, parsed and language-detected at most once per preview.
struct Sources {
    files: RefCell<HashMap<String, Option<Rc<Source>>>>,
}

impl Sources {
    fn new() -> Sources {
        Sources {
            files: RefCell::new(HashMap::new()),
        }
    }

    fn get(&self, path: &str) -> Option<Rc<Source>> {
        let mut files = self.files.borrow_mut();
        if let Some(cached) = files.get(path) {
            return cached.clone();
        }
        let source = Source::open(path).map(Rc::new);
        files.insert(path.to_string(), source.clone());
        source
    }

    fn language(&self, path: &str) -> Option<&'static str> {
        language_for(path)
    }

    /// Tree-sitter tree for `path`, or `None` without a grammar / on a parse
    /// failure. Unlike the CRG this is not cached across calls: the preview
    /// reads each file a bounded number of times and re-parsing keeps node
    /// lifetimes simple.
    fn tree(&self, path: &str) -> Option<Tree> {
        let language = self.language(path)?;
        let source = self.get(path)?;
        parse_tree(&source, language)
    }
}

fn parse_tree(source: &Source, language: &str) -> Option<Tree> {
    let grammar = grammar_for(language)?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&grammar).ok()?;
    parser.parse(&source.data, None)
}

/// Python source as `ast.parse` sees it: a lone CR is a line break to Python
/// but not to `split("\n")`, so line numbers would disagree; such a file is
/// left to the lexical fallback (CRG parity).
fn python_tree(source: &Source) -> Option<Tree> {
    if source.text.contains('\r') && source.text.replace("\r\n", "").contains('\r') {
        return None;
    }
    parse_tree(source, "python")
}

fn node_text<'a>(node: Node, source: &'a Source) -> &'a str {
    node.utf8_text(&source.data).unwrap_or("")
}

fn node_line(node: Node) -> i64 {
    node.start_position().row as i64 + 1
}

fn node_byte_col(node: Node) -> usize {
    node.start_position().column
}

/// One exact place to rename: `(line, 0-based char column, site, replacement)`.
/// The replacement is `None` for the plain new name.
#[derive(Debug, Clone)]
struct Occ {
    line: i64,
    col: i64,
    site: String,
    replacement: Option<String>,
}

/// A graph node the rename targets.
struct TargetNode {
    kind: String,
    name: String,
    qualified_name: String,
    file_path: String,
    line_start: Option<i64>,
    line_end: Option<i64>,
    language: Option<String>,
    parent_name: Option<String>,
}

struct EdgeRow {
    kind: String,
    #[allow(dead_code)]
    target: String,
    file_path: String,
    line: i64,
    extra: serde_json::Value,
}

// ---------------------------------------------------------------------------
// Graph reads
// ---------------------------------------------------------------------------

fn edge_row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<EdgeRow> {
    let kind: String = r.get(0)?;
    let target: String = r.get(1)?;
    let file_path: String = r.get(2)?;
    let line: Option<i64> = r.get(3)?;
    let extra_raw: Option<String> = r.get(4)?;
    let extra = extra_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    Ok(EdgeRow {
        kind,
        target,
        file_path,
        line: line.unwrap_or(0),
        extra,
    })
}

const EDGE_COLS: &str = "kind, target_qualified, file_path, line, extra";

fn edges_by_target(conn: &Connection, qualified_name: &str) -> Vec<EdgeRow> {
    let sql = format!("SELECT {EDGE_COLS} FROM edges WHERE target_qualified = ?1 ORDER BY id");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    stmt.query_map([qualified_name], edge_row_from)
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

/// IMPORTS_FROM targets of `file_path`, keyed by the statement's line.
fn import_targets_by_line(conn: &Connection, file_path: &str) -> HashMap<i64, HashSet<String>> {
    let mut out: HashMap<i64, HashSet<String>> = HashMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT line, target_qualified FROM edges \
         WHERE source_qualified = ?1 AND kind = 'IMPORTS_FROM'",
    ) else {
        return out;
    };
    let rows = stmt.query_map([file_path], |r| {
        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
    });
    if let Ok(rows) = rows {
        for row in rows.filter_map(|r| r.ok()) {
            out.entry(row.0.unwrap_or(0)).or_default().insert(row.1);
        }
    }
    out
}

/// Files with an IMPORTS_FROM edge into `module_file`, sorted.
fn importer_files(conn: &Connection, module_file: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT file_path FROM edges \
         WHERE target_qualified = ?1 AND kind = 'IMPORTS_FROM' ORDER BY file_path",
    ) else {
        return Vec::new();
    };
    stmt.query_map([module_file], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

/// CALLS edges whose target is the bare name, filtered to compatible
/// languages exactly like `search_edges_by_target_name`.
fn bare_call_edges(conn: &Connection, name: &str, language: Option<&str>) -> Vec<EdgeRow> {
    let langs = language.and_then(compatible_edge_languages);
    let rows: Vec<EdgeRow> = match langs {
        Some(langs) => {
            let placeholders = langs.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
            let sql = format!(
                "SELECT edges.kind, edges.target_qualified, edges.file_path, edges.line, edges.extra \
                 FROM edges \
                 JOIN nodes ON nodes.qualified_name = edges.source_qualified \
                 WHERE edges.target_qualified = ?1 AND edges.kind = 'CALLS' \
                 AND nodes.language IN ({placeholders}) ORDER BY edges.id"
            );
            let mut params: Vec<String> = vec![name.to_string()];
            params.extend(langs);
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return Vec::new();
            };
            stmt.query_map(rusqlite::params_from_iter(params.iter()), edge_row_from)
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        }
        None => {
            let sql = format!(
                "SELECT {EDGE_COLS} FROM edges WHERE target_qualified = ?1 \
                 AND kind = 'CALLS' ORDER BY id"
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return Vec::new();
            };
            stmt.query_map([name], edge_row_from)
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        }
    };
    rows
}

/// Every file path the graph represents (nodes plus edges), as the CRG's
/// `get_all_files`.
fn all_files(conn: &Connection) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT file_path FROM nodes \
         WHERE extra IS NULL OR json_valid(extra) = 0 \
         OR COALESCE(json_extract(extra, '$.virtual'), 0) != 1 \
         UNION SELECT file_path FROM edges",
    ) else {
        return Vec::new();
    };
    stmt.query_map([], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

const NODE_COLS: &str =
    "kind, name, qualified_name, file_path, line_start, line_end, language, parent_name";

fn node_row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<TargetNode> {
    Ok(TargetNode {
        kind: r.get(0)?,
        name: r.get(1)?,
        qualified_name: r.get(2)?,
        file_path: r.get(3)?,
        line_start: r.get(4)?,
        line_end: r.get(5)?,
        language: r.get(6)?,
        parent_name: r.get(7)?,
    })
}

fn get_node(conn: &Connection, qualified_name: &str) -> Option<TargetNode> {
    let sql = format!("SELECT {NODE_COLS} FROM nodes WHERE qualified_name = ?1 LIMIT 1");
    conn.query_row(&sql, [qualified_name], node_row_from).ok()
}

/// The node `old_name` names exactly, or `None`.
///
/// A qualified name (absolute, or `path/to/file.py::Symbol` relative to the
/// repository) picks one node. Otherwise the name must equal a symbol
/// (`helper`, `Widget.render`) or, failing that, a node's bare name; of
/// several such nodes the first by file and line is taken, and the preview's
/// `qualified_name` says which. There is no fuzzy fallback: the edits rename
/// the node's own name, so asking for `helper` must never rename
/// `helper_count`.
fn rename_target(conn: &Connection, root: &Path, old_name: &str) -> Option<TargetNode> {
    let mut node = get_node(conn, old_name);
    if node.is_none() && old_name.contains("::") {
        let joined = root.join(old_name);
        node = get_node(conn, &normalize_file_path(&joined.to_string_lossy()));
    }
    if node.is_some() || old_name.contains("::") {
        return node.filter(|n| n.kind != "File");
    }

    let sql = format!(
        "SELECT {NODE_COLS} FROM nodes \
         WHERE (symbol = ?1 OR qualified_name = ?1) AND kind != 'File' LIMIT 500"
    );
    let mut candidates: Vec<TargetNode> = conn
        .prepare(&sql)
        .and_then(|mut s| {
            s.query_map([old_name], node_row_from)
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
        })
        .unwrap_or_default();

    if candidates.is_empty() {
        let sql = format!(
            "SELECT {NODE_COLS} FROM nodes \
             WHERE name = ?1 AND kind != 'File' AND kind != 'Output' LIMIT 500"
        );
        candidates = conn
            .prepare(&sql)
            .and_then(|mut s| {
                s.query_map([old_name], node_row_from)
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
    }

    if candidates.is_empty() {
        return None;
    }
    if candidates.len() > 1 {
        tracing::info!(
            "rename_preview: {:?} names {} symbols; pass a qualified name to pick another",
            old_name,
            candidates.len()
        );
    }
    candidates.sort_by_key(|n| (n.file_path.clone(), n.line_start.unwrap_or(i64::MAX)));
    candidates.into_iter().next()
}

// ---------------------------------------------------------------------------
// Bare-call receiver evidence (port of `receiver_evidence_admits`)
// ---------------------------------------------------------------------------

/// The class a settled edge's claimed endpoint put the method on, if any.
/// `a.py::Helper.ping` gives `Helper`; `a.py::ping` gives `None`.
fn claimed_owner(extra: &serde_json::Value) -> Option<String> {
    let claimed = extra.get(CLAIMED_ENDPOINT_KEY)?.as_str()?;
    let tail = claimed.rsplit("::").next().unwrap_or(claimed);
    match tail.rsplit_once('.') {
        Some((owner, _)) if !owner.is_empty() => Some(owner.to_string()),
        _ => None,
    }
}

/// Can a method whose class is `parent_name` be the one `owner` named?
///
/// Scopes are compared from the innermost name out, as far as both go.
/// `Alpha.Inner` is not `Beta.Inner`, but a side that knew only `Inner` is no
/// evidence against `Outer.Inner`.
fn same_owner(parent_name: Option<&str>, owner: &str) -> bool {
    let have: Vec<&str> = parent_name.unwrap_or("").split('.').collect();
    let want: Vec<&str> = owner.split('.').collect();
    let depth = have.len().min(want.len());
    have[have.len() - depth..] == want[want.len() - depth..]
}

/// Narrow a bare-name candidate to what the edge's `receiver_binding` can
/// actually hold (`module` or `class` bindings carry their own evidence; any
/// other binding means the parser could attribute the call to nothing).
fn receiver_binding_admits(extra: &serde_json::Value, node: &TargetNode) -> bool {
    match extra.get("receiver_binding").and_then(|v| v.as_str()) {
        Some("module") => {
            let module = extra.get("receiver_module").and_then(|v| v.as_str());
            !module.is_none_or(str::is_empty)
                && node.parent_name.is_none()
                && node.file_path == module.unwrap_or_default()
        }
        Some("class") => {
            let Some(class_name) = extra.get("receiver_class").and_then(|v| v.as_str()) else {
                return false;
            };
            if class_name.is_empty() {
                return false;
            }
            let class_file = extra.get("receiver_class_file").and_then(|v| v.as_str());
            let scopes: Vec<String> = match extra.get("receiver_scopes") {
                Some(serde_json::Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .filter(|s| !s.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            let mut lookup: Vec<String> = scopes;
            lookup.push(class_name.to_string());
            lookup.iter().any(|path| {
                node.parent_name.as_deref() == Some(path.as_str())
                    && class_file.is_none_or(|f| node.file_path == f)
            })
        }
        _ => false,
    }
}

/// Can this bare CALLS edge's receiver evidence mean `node`?
///
/// An edge carrying no `claimed_endpoint` at all is a plain `foo(...)` call
/// admitted unchanged; a settled edge naming a class only matches a method of
/// that class.
fn edge_admits_bare_target(extra: &serde_json::Value, node: &TargetNode) -> bool {
    if extra.get("receiver_binding").is_none() {
        let mut owner = claimed_owner(extra);
        if owner.is_none()
            && extra.get("receiver_resolution").and_then(|v| v.as_str())
                == Some("typed_receiver_unresolved")
        {
            owner = extra
                .get("receiver_type")
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
        return match owner {
            None => true,
            Some(owner) => same_owner(node.parent_name.as_deref(), &owner),
        };
    }
    receiver_binding_admits(extra, node)
}

// ---------------------------------------------------------------------------
// Python import resolution helpers (shared with the Python scan)
// ---------------------------------------------------------------------------

/// Whether `target` is the file of the module spelled `module_path`.
fn py_module_matches(target: &str, module_path: &str, exact: bool) -> bool {
    for ending in PY_MODULE_ENDINGS {
        let candidate = format!("{module_path}{ending}");
        if target == candidate || (!exact && target.ends_with(&format!("/{candidate}"))) {
            return true;
        }
    }
    false
}

/// The directory that holds the top package of `dotted`, from the files the
/// graph resolved an import of it to (`/repo` for `pkg.util` resolved to
/// `/repo/pkg/util.py`).
fn py_module_base(dotted: &str, targets: &HashSet<String>) -> Option<String> {
    let rel = format!("/{}", dotted.replace('.', "/"));
    for target in targets {
        for ending in ["/__init__.py", "/__init__.pyi", ".py", ".pyi", ".pyw"] {
            if let Some(module) = target.strip_suffix(ending) {
                if let Some(base) = module.strip_suffix(&rel) {
                    return Some(base.to_string());
                }
                break;
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Python: one name, resolved by scope
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PyScopeKind {
    Module,
    Function,
    Class,
    Comprehension,
}

/// A Python scope, as far as one name is concerned.
struct PyScope {
    kind: PyScopeKind,
    parent: Option<usize>,
    binds: bool,
    bound_yet: bool,
    /// 0 = none, 1 = global, 2 = nonlocal
    declared: u8,
    target: bool,
    star: bool,
}

impl PyScope {
    fn new(kind: PyScopeKind, parent: Option<usize>) -> PyScope {
        PyScope {
            kind,
            parent,
            binds: false,
            bound_yet: false,
            declared: 0,
            target: false,
            star: false,
        }
    }

    fn bind(&mut self, target: bool) {
        self.binds = true;
        self.bound_yet = true;
        if target {
            self.target = true;
        }
    }
}

/// An `x.name` use of the symbol, kept until the module's exporters are known.
struct PyAttr {
    dotted: Option<String>,
    line: i64,
    col: i64,
}

/// A string literal collected from `__all__`, before its column is known.
struct PyAllEntry {
    line: i64,
    byte_col: usize,
    text: String,
}

/// Every place one Python module spells the symbol being renamed.
///
/// Python resolves a name per scope, so this does too: an occurrence is
/// renamed when it resolves to a scope whose binding of the name is the
/// symbol itself -- its definition, or an import of it from a module that
/// exports it. A parameter, a local variable or a class attribute that
/// happens to share the name resolves elsewhere and is left alone. Comments
/// and strings are not names at all, except the string entries of `__all__`,
/// which are renamed where the module's own binding is.
struct PyScan {
    src: Rc<Source>,
    name: String,
    target_def: Option<(usize, usize)>,
    import_targets: HashMap<i64, HashSet<String>>,
    exporters: Rc<RefCell<HashSet<String>>>,
    scopes: Vec<PyScope>,
    root: usize,
    /// Occurrences whose fate depends on the scope they resolve to.
    uses: Vec<(usize, i64, i64, String)>,
    /// Occurrences renamed whatever the scope: names imported from an
    /// exporting module.
    fixed: Vec<Occ>,
    attributes: Vec<PyAttr>,
    module_prefixes: HashSet<String>,
    /// Names bound to a module, by the module's path without its ending
    /// (`pkg` -> `/repo/pkg` after `import pkg`), so that `pkg.util.name` is
    /// followed to `/repo/pkg/util.py`.
    module_paths: HashMap<String, String>,
    all_entries: Vec<PyAllEntry>,
    /// Node ids of Name nodes that are called.
    called: HashSet<usize>,
}

impl PyScan {
    fn new(
        src: Rc<Source>,
        name: String,
        target_def: Option<(usize, usize)>,
        import_targets: HashMap<i64, HashSet<String>>,
        exporters: Rc<RefCell<HashSet<String>>>,
    ) -> PyScan {
        PyScan {
            src,
            name,
            target_def,
            import_targets,
            exporters,
            scopes: vec![PyScope::new(PyScopeKind::Module, None)],
            root: 0,
            uses: Vec::new(),
            fixed: Vec::new(),
            attributes: Vec::new(),
            module_prefixes: HashSet::new(),
            module_paths: HashMap::new(),
            all_entries: Vec::new(),
            called: HashSet::new(),
        }
    }

    fn new_scope(&mut self, kind: PyScopeKind, parent: usize) -> usize {
        self.scopes.push(PyScope::new(kind, Some(parent)));
        self.scopes.len() - 1
    }

    fn bind(&mut self, scope: usize, target: bool) {
        self.scopes[scope].bind(target);
    }

    /// Where a class body looks up a name it has not bound yet.
    fn outside_class(&self, scope: usize) -> usize {
        let mut scope = self.scopes[scope].parent.unwrap_or(scope);
        while self.scopes[scope].kind == PyScopeKind::Class && self.scopes[scope].parent.is_some() {
            scope = self.scopes[scope].parent.unwrap();
        }
        scope
    }

    /// The scope whose binding an occurrence in `scope` refers to.
    fn owner(&self, scope: usize) -> usize {
        let mut current = scope;
        loop {
            let s = &self.scopes[current];
            if s.declared == 1 {
                return self.root;
            }
            if s.parent.is_none() || (s.binds && s.declared != 2) {
                return current;
            }
            current = s.parent.unwrap();
            // A nested scope never sees a class body's names.
            while self.scopes[current].kind == PyScopeKind::Class
                && self.scopes[current].parent.is_some()
            {
                current = self.scopes[current].parent.unwrap();
            }
        }
    }

    fn use_at(&mut self, scope: usize, line: i64, byte_col: usize, site: &str) {
        let col = self.src.char_col(line, byte_col);
        self.uses.push((scope, line, col, site.to_string()));
    }

    fn is_target_def(&self, node: Node) -> bool {
        self.target_def == Some((node.start_byte(), node.end_byte()))
    }

    // -- driver ------------------------------------------------------------

    /// Returns the occurrences to rename and whether the module binds it.
    ///
    /// The second value says the module's own global name is renamed, so the
    /// module now exports the new name and its importers must follow.
    fn run(&mut self, tree: &Tree) -> (Vec<Occ>, bool) {
        let root = tree.root_node();
        for stmt in root.named_children(&mut root.walk()) {
            self.collect_all(stmt);
            self.visit(stmt, self.root, false);
        }
        let root_scope = self.root;
        if self.scopes[root_scope].star && !self.scopes[root_scope].binds {
            self.bind(root_scope, true);
        }
        let mut found = self.fixed.clone();
        let uses = std::mem::take(&mut self.uses);
        for (scope, line, col, site) in uses {
            if self.scopes[self.owner(scope)].target {
                found.push(Occ {
                    line,
                    col,
                    site,
                    replacement: None,
                });
            }
        }
        if self.scopes[root_scope].target {
            for entry in &self.all_entries {
                if let Some(col) = self.string_entry_col(entry) {
                    found.push(Occ {
                        line: entry.line,
                        col,
                        site: "__all__".to_string(),
                        replacement: None,
                    });
                }
            }
        }
        for attr in &self.attributes {
            if self.names_exporter(attr.dotted.as_deref()) {
                found.push(Occ {
                    line: attr.line,
                    col: attr.col,
                    site: "attribute".to_string(),
                    replacement: None,
                });
            }
        }
        (found, self.scopes[root_scope].target)
    }

    /// Whether `dotted` is a module that exports the symbol.
    fn names_exporter(&self, dotted: Option<&str>) -> bool {
        let Some(dotted) = dotted else {
            return false;
        };
        if self.module_prefixes.contains(dotted) {
            return true;
        }
        let (root_part, rest) = match dotted.split_once('.') {
            Some((r, rest)) => (r, Some(rest)),
            None => (dotted, None),
        };
        let Some(path) = self.module_paths.get(root_part) else {
            return false;
        };
        let path = match rest {
            Some(rest) => format!("{path}/{}", rest.replace('.', "/")),
            None => path.clone(),
        };
        self.exporters
            .borrow()
            .iter()
            .any(|e| py_module_matches(e, &path, true))
    }

    // -- __all__ -----------------------------------------------------------

    /// Remember `__all__` string entries spelling the name.
    fn collect_all(&mut self, stmt: Node) {
        let mut values: Vec<Node> = Vec::new();
        match stmt.kind() {
            "assignment" | "augmented_assignment" => {
                if let Some(left) = stmt.child_by_field_name("left")
                    && left.kind() == "identifier"
                    && node_text(left, &self.src) == "__all__"
                    && let Some(right) = stmt.child_by_field_name("right")
                {
                    values.push(right);
                }
            }
            "call" => {
                let func = stmt.child_by_field_name("function");
                let is_all_method = func.is_some_and(|f| {
                    f.kind() == "attribute"
                        && f.child_by_field_name("object").is_some_and(|o| {
                            o.kind() == "identifier" && node_text(o, &self.src) == "__all__"
                        })
                });
                if is_all_method && let Some(args) = stmt.child_by_field_name("arguments") {
                    for arg in args.named_children(&mut args.walk()) {
                        values.push(arg);
                    }
                }
            }
            "expression_statement" => {
                // tree-sitter wraps module-level assignments in an
                // expression_statement; recurse so `__all__ = [...]` and
                // `__all__.extend(...)` are both seen.
                for child in stmt.named_children(&mut stmt.walk()) {
                    match child.kind() {
                        "assignment" | "augmented_assignment" | "call" => self.collect_all(child),
                        _ => {}
                    }
                }
            }
            "if_statement" | "try_statement" => {
                for child in stmt.named_children(&mut stmt.walk()) {
                    match child.kind() {
                        "block" | "else_clause" | "elif_clause" | "except_clause"
                        | "finally_clause" => {
                            for inner in child.named_children(&mut child.walk()) {
                                self.collect_all(inner);
                            }
                        }
                        _ => self.collect_all(child),
                    }
                }
            }
            _ => {}
        }
        for value in values {
            self.collect_string_constants(value);
        }
    }

    /// Every one-line plain string literal whose content is the name.
    fn collect_string_constants(&mut self, node: Node) {
        if node.kind() == "string" {
            if node.start_position().row == node.end_position().row {
                self.all_entries.push(PyAllEntry {
                    line: node_line(node),
                    byte_col: node_byte_col(node),
                    text: node_text(node, &self.src).to_string(),
                });
            }
            return;
        }
        for child in node.named_children(&mut node.walk()) {
            self.collect_string_constants(child);
        }
    }

    /// Column of the name inside a one-line `"name"` literal.
    fn string_entry_col(&self, entry: &PyAllEntry) -> Option<i64> {
        let text = &entry.text;
        let bytes = text.as_bytes();
        let mut prefix = 0usize;
        if bytes.len() > 1 && matches!(bytes[0], b'r' | b'R' | b'u' | b'U') {
            prefix = 1;
        }
        if prefix >= bytes.len() {
            return None;
        }
        let quote = bytes[prefix];
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let quote_len = if bytes.len() >= prefix + 6
            && bytes[prefix + 1] == quote
            && bytes[prefix + 2] == quote
        {
            3
        } else {
            1
        };
        if bytes.len() < prefix + 2 * quote_len {
            return None;
        }
        let content = &text[prefix + quote_len..text.len() - quote_len];
        if content != self.name {
            return None;
        }
        // The literal must close with the same quote it opened with.
        if bytes[bytes.len() - quote_len..] != bytes[prefix..prefix + quote_len] {
            return None;
        }
        let start = self.src.char_col(entry.line, entry.byte_col);
        Some(start + (prefix + quote_len) as i64)
    }

    // -- visitor -----------------------------------------------------------

    fn visit(&mut self, node: Node, scope: usize, bind: bool) {
        match node.kind() {
            "comment" | "string_start" | "string_end" | "string_content" => {}
            "string" => {
                // An f-string's interpolation is code in the enclosing scope:
                // the CRG reads it through the AST walk, which descends into
                // JoinedStr. The string text itself is not code.
                for child in node.named_children(&mut node.walk()) {
                    self.visit(child, scope, false);
                }
            }
            "decorated_definition" => {
                for child in node.named_children(&mut node.walk()) {
                    if child.kind() == "decorator" {
                        self.visit(child, scope, false);
                    }
                }
                if let Some(def) = node.child_by_field_name("definition") {
                    self.visit(def, scope, false);
                }
            }
            "function_definition" | "class_definition" => self.visit_def(node, scope),
            "lambda" => self.visit_lambda(node, scope),
            "list_comprehension"
            | "set_comprehension"
            | "generator_expression"
            | "dictionary_comprehension" => self.visit_comprehension(node, scope),
            "identifier" => self.visit_name(node, scope, bind),
            "assignment" | "augmented_assignment" => {
                if let Some(t) = node.child_by_field_name("type") {
                    self.visit(t, scope, false);
                }
                if let Some(v) = node.child_by_field_name("right") {
                    self.visit(v, scope, false);
                }
                if let Some(l) = node.child_by_field_name("left") {
                    self.visit(l, scope, true);
                }
            }
            "for_statement" => {
                for r in node.children_by_field_name("right", &mut node.walk()) {
                    self.visit(r, scope, false);
                }
                if let Some(l) = node.child_by_field_name("left") {
                    self.visit(l, scope, true);
                }
                if let Some(b) = node.child_by_field_name("body") {
                    self.visit(b, scope, false);
                }
                if let Some(a) = node.child_by_field_name("alternative") {
                    self.visit(a, scope, false);
                }
            }
            "named_expression" => {
                // Evaluation order: the value runs before the target is bound;
                // the walrus target always belongs to an enclosing scope.
                if let Some(v) = node.child_by_field_name("value") {
                    self.visit(v, scope, false);
                }
                let mut owner = scope;
                while self.scopes[owner].kind == PyScopeKind::Comprehension
                    && self.scopes[owner].parent.is_some()
                {
                    owner = self.scopes[owner].parent.unwrap();
                }
                if let Some(n) = node.child_by_field_name("name") {
                    self.visit(n, owner, true);
                }
            }
            "global_statement" | "nonlocal_statement" => {
                let keyword = if node.kind() == "global_statement" {
                    "global"
                } else {
                    "nonlocal"
                };
                for child in node.named_children(&mut node.walk()) {
                    if child.kind() != "identifier" {
                        continue;
                    }
                    if node_text(child, &self.src) == self.name {
                        self.scopes[scope].declared = if keyword == "global" { 1 } else { 2 };
                        self.use_at(scope, node_line(child), node_byte_col(child), "reference");
                    }
                }
            }
            "import_statement" => self.visit_import(node, scope),
            "import_from_statement" => self.visit_import_from(node, scope),
            "except_clause" => self.visit_except(node, scope),
            "attribute" => {
                let object = node.child_by_field_name("object");
                if let Some(o) = object {
                    self.visit(o, scope, false);
                }
                if let Some(a) = node.child_by_field_name("attribute")
                    && node_text(a, &self.src) == self.name
                {
                    let line = node_line(a);
                    let dotted = object.and_then(|o| self.dotted_text(o));
                    self.attributes.push(PyAttr {
                        dotted,
                        line,
                        col: self.src.char_col(line, node_byte_col(a)),
                    });
                }
            }
            "call" => {
                if let Some(f) = node.child_by_field_name("function") {
                    if f.kind() == "identifier" {
                        self.called.insert(f.id());
                    }
                    self.visit(f, scope, false);
                }
                if let Some(args) = node.child_by_field_name("arguments") {
                    self.visit(args, scope, false);
                }
            }
            "keyword_argument" => {
                // The keyword's name is not the symbol it may spell.
                if let Some(v) = node.child_by_field_name("value") {
                    self.visit(v, scope, false);
                }
            }
            "subscript" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.visit(v, scope, false);
                }
                for s in node.children_by_field_name("subscript", &mut node.walk()) {
                    self.visit(s, scope, false);
                }
            }
            _ if node.kind().contains("pattern") => {
                // A match-statement capture: a binding with no useful position.
                // It only matters if it rebinds the renamed name.
                for child in node.named_children(&mut node.walk()) {
                    if child.kind() == "identifier" && node_text(child, &self.src) == self.name {
                        self.bind(scope, false);
                    } else if child.kind() != "string" {
                        self.visit(child, scope, false);
                    }
                }
            }
            _ => {
                for child in node.named_children(&mut node.walk()) {
                    self.visit(child, scope, bind);
                }
            }
        }
    }

    /// `a.b.c` for a Name/Attribute chain, else `None`.
    fn dotted_text(&self, node: Node) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut current = node;
        while current.kind() == "attribute" {
            let attr = current.child_by_field_name("attribute")?;
            parts.push(node_text(attr, &self.src).to_string());
            current = current.child_by_field_name("object")?;
        }
        if current.kind() != "identifier" {
            return None;
        }
        parts.push(node_text(current, &self.src).to_string());
        parts.reverse();
        Some(parts.join("."))
    }

    fn visit_def(&mut self, node: Node, scope: usize) {
        let params = node.child_by_field_name("parameters");
        let is_function = node.kind() == "function_definition";
        if is_function {
            if let Some(p) = params {
                self.visit_arguments(p, scope);
            }
            if let Some(rt) = node.child_by_field_name("return_type") {
                self.visit(rt, scope, false);
            }
        } else if let Some(sup) = node.child_by_field_name("superclasses") {
            self.visit(sup, scope, false);
        }
        if let Some(tp) = node.child_by_field_name("type_parameters") {
            self.visit(tp, scope, false);
        }
        self.bind_definition(node, scope);
        let kind = if is_function {
            PyScopeKind::Function
        } else {
            PyScopeKind::Class
        };
        let inner = self.new_scope(kind, scope);
        if let Some(p) = params {
            self.bind_arguments(p, inner);
        }
        if let Some(body) = node.child_by_field_name("body") {
            for stmt in body.named_children(&mut body.walk()) {
                self.visit(stmt, inner, false);
            }
        }
    }

    fn visit_lambda(&mut self, node: Node, scope: usize) {
        let params = node.child_by_field_name("parameters");
        if let Some(p) = params {
            self.visit_arguments(p, scope);
        }
        let inner = self.new_scope(PyScopeKind::Function, scope);
        if let Some(p) = params {
            self.bind_arguments(p, inner);
        }
        if let Some(b) = node.child_by_field_name("body") {
            self.visit(b, inner, false);
        }
    }

    fn bind_definition(&mut self, node: Node, scope: usize) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        if node_text(name_node, &self.src) != self.name {
            return;
        }
        let is_target = self.is_target_def(node);
        self.bind(scope, is_target);
        // The definition's name as a code token: the `name` field spells it
        // exactly, wherever decorators start the node.
        let site = if is_target { "definition" } else { "reference" };
        self.use_at(scope, node_line(name_node), node_byte_col(name_node), site);
    }

    /// Annotations and defaults run in the enclosing scope.
    fn visit_arguments(&mut self, args: Node, scope: usize) {
        for child in args.named_children(&mut args.walk()) {
            match child.kind() {
                "default_parameter" | "typed_default_parameter" => {
                    if let Some(t) = child.child_by_field_name("type") {
                        self.visit(t, scope, false);
                    }
                    if let Some(v) = child.child_by_field_name("value") {
                        self.visit(v, scope, false);
                    }
                }
                "typed_parameter" => {
                    if let Some(t) = child.child_by_field_name("type") {
                        self.visit(t, scope, false);
                    }
                }
                _ => {}
            }
        }
    }

    fn parameter_name_nodes<'t>(&self, args: Node<'t>) -> Vec<Node<'t>> {
        let mut out = Vec::new();
        for child in args.named_children(&mut args.walk()) {
            match child.kind() {
                "identifier" => out.push(child),
                "default_parameter" | "typed_default_parameter" => {
                    if let Some(n) = child.child_by_field_name("name") {
                        out.push(n);
                    }
                }
                "typed_parameter" | "list_splat_pattern" | "dictionary_splat_pattern" => {
                    for inner in child.named_children(&mut child.walk()) {
                        if inner.kind() == "identifier" {
                            out.push(inner);
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn bind_arguments(&mut self, args: Node, inner: usize) {
        for name_node in self.parameter_name_nodes(args) {
            if node_text(name_node, &self.src) == self.name {
                self.bind(inner, false);
                self.use_at(
                    inner,
                    node_line(name_node),
                    node_byte_col(name_node),
                    "reference",
                );
            }
        }
    }

    fn visit_comprehension(&mut self, node: Node, scope: usize) {
        let mut clauses: Vec<Node> = Vec::new();
        for child in node.named_children(&mut node.walk()) {
            if child.kind() == "for_in_clause" {
                clauses.push(child);
            }
        }
        // The first iterable is evaluated in the enclosing scope.
        if let Some(first) = clauses.first() {
            for r in first.children_by_field_name("right", &mut first.walk()) {
                if !r.is_named() {
                    continue;
                }
                self.visit(r, scope, false);
            }
        }
        let inner = self.new_scope(PyScopeKind::Comprehension, scope);
        for (index, clause) in clauses.iter().enumerate() {
            if index > 0 {
                for r in clause.children_by_field_name("right", &mut clause.walk()) {
                    if !r.is_named() {
                        continue;
                    }
                    self.visit(r, inner, false);
                }
            }
            if let Some(l) = clause.child_by_field_name("left") {
                self.visit(l, inner, true);
            }
            for child in clause.named_children(&mut clause.walk()) {
                if child.kind() == "if_clause" {
                    for c in child.named_children(&mut child.walk()) {
                        self.visit(c, inner, false);
                    }
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body, inner, false);
        }
    }

    fn visit_except(&mut self, node: Node, scope: usize) {
        for v in node.children_by_field_name("value", &mut node.walk()) {
            self.visit(v, scope, false);
        }
        if let Some(a) = node.child_by_field_name("alias") {
            if a.kind() == "identifier" && node_text(a, &self.src) == self.name {
                self.bind(scope, false);
                self.use_at(scope, node_line(a), node_byte_col(a), "reference");
            } else {
                self.visit(a, scope, true);
            }
        }
        for child in node.named_children(&mut node.walk()) {
            if child.kind() == "block" {
                self.visit(child, scope, false);
            }
        }
    }

    // -- imports -----------------------------------------------------------

    fn visit_import(&mut self, node: Node, scope: usize) {
        let line = node_line(node);
        let targets = self.import_targets.get(&line).cloned().unwrap_or_default();
        let exporters = self.exporters.borrow();
        let exporting: HashSet<String> = targets
            .intersection(&exporters)
            .cloned()
            .collect::<HashSet<String>>();
        drop(exporters);
        let names: Vec<Node> = node
            .children_by_field_name("name", &mut node.walk())
            .collect();
        for alias in &names {
            let (imported, asname) = match alias.kind() {
                "dotted_name" => (node_text(*alias, &self.src).to_string(), None),
                "aliased_import" => {
                    let name_node = alias.child_by_field_name("name");
                    let alias_node = alias.child_by_field_name("alias");
                    (
                        name_node
                            .map(|n| node_text(n, &self.src).to_string())
                            .unwrap_or_default(),
                        alias_node.map(|a| node_text(a, &self.src).to_string()),
                    )
                }
                _ => continue,
            };
            let module_path = imported.replace('.', "/");
            let matches_exporter = exporting
                .iter()
                .any(|t| py_module_matches(t, &module_path, false));
            if matches_exporter || (!exporting.is_empty() && names.len() == 1) {
                let prefix = asname.clone().unwrap_or_else(|| imported.clone());
                self.module_prefixes.insert(prefix);
            }
            let bound = asname
                .clone()
                .unwrap_or_else(|| imported.split('.').next().unwrap_or(&imported).to_string());
            if let Some(base) = py_module_base(&imported, &targets) {
                let module = if asname.is_some() {
                    imported.clone()
                } else {
                    bound.clone()
                };
                self.module_paths.insert(
                    bound.clone(),
                    format!("{base}/{}", module.replace('.', "/")),
                );
            }
            if bound == self.name {
                self.bind(scope, false);
                if let Some(alias_node) = alias.child_by_field_name("alias") {
                    self.use_at(
                        scope,
                        node_line(alias_node),
                        node_byte_col(alias_node),
                        "import",
                    );
                }
            }
        }
    }

    fn visit_import_from(&mut self, node: Node, scope: usize) {
        let line = node_line(node);
        let targets = self.import_targets.get(&line).cloned().unwrap_or_default();
        let module_name = node.child_by_field_name("module_name");
        // The names are the statement's aliases, including `*`.
        let aliases: Vec<Node> = node
            .named_children(&mut node.walk())
            .filter(|child| {
                child.id() != module_name.map(|m| m.id()).unwrap_or(usize::MAX)
                    && matches!(
                        child.kind(),
                        "dotted_name" | "aliased_import" | "wildcard_import"
                    )
            })
            .collect();
        let mut module = String::new();
        let mut level = 0usize;
        if let Some(m) = module_name {
            match m.kind() {
                "dotted_name" => module = node_text(m, &self.src).to_string(),
                "relative_import" => {
                    for child in m.named_children(&mut m.walk()) {
                        if child.kind() == "import_prefix" {
                            level += node_text(child, &self.src).matches('.').count();
                        } else if child.kind() == "dotted_name" {
                            module = node_text(child, &self.src).to_string();
                        }
                    }
                }
                _ => {}
            }
        }
        let exact = level > 0;
        let mut module_path = module.replace('.', "/");
        if exact {
            let mut base = match self.src.path.rfind('/') {
                Some(i) => self.src.path[..i].to_string(),
                None => String::new(),
            };
            for _ in 1..level {
                base = match base.rfind('/') {
                    Some(i) => base[..i].to_string(),
                    None => String::new(),
                };
            }
            module_path = if module_path.is_empty() {
                base
            } else {
                format!("{base}/{module_path}")
            };
        }

        let submodule_of = |target: &str, imported: &str| -> bool {
            let prefix = if module_path.is_empty() {
                imported.to_string()
            } else {
                format!("{module_path}/{imported}")
            };
            py_module_matches(target, &prefix, exact)
        };

        let mut module_targets: HashSet<String> = targets
            .iter()
            .filter(|t| py_module_matches(t, &module_path, exact))
            .cloned()
            .collect();
        if module_targets.is_empty() {
            // A resolution these rules do not spell: every target that is not
            // one of the submodules the statement names.
            let names: Vec<String> = aliases
                .iter()
                .filter_map(|n| match n.kind() {
                    "dotted_name" => Some(node_text(*n, &self.src).to_string()),
                    "aliased_import" => n
                        .child_by_field_name("name")
                        .map(|c| node_text(c, &self.src).to_string()),
                    "wildcard_import" => Some("*".to_string()),
                    _ => None,
                })
                .collect();
            module_targets = targets
                .iter()
                .filter(|t| !names.iter().any(|n| submodule_of(t, n)))
                .cloned()
                .collect();
        }
        let from_exporter = !self
            .exporters
            .borrow()
            .intersection(&module_targets)
            .collect::<HashSet<_>>()
            .is_empty();
        let mut absolute: Option<String> = None;
        if !exact && !module.is_empty() {
            let mut candidates: Vec<String> = vec![module.clone()];
            for child in &aliases {
                if child.kind() == "dotted_name" {
                    candidates.push(format!("{module}.{}", node_text(*child, &self.src)));
                }
            }
            for dotted in candidates {
                if let Some(top) = py_module_base(&dotted, &targets) {
                    absolute = Some(format!("{top}/{module_path}"));
                    break;
                }
            }
        }

        for alias in aliases {
            if alias.kind() == "wildcard_import" {
                if from_exporter && scope == self.root {
                    self.scopes[scope].star = true;
                }
                continue;
            }
            let (imported, asname) = match alias.kind() {
                "dotted_name" => (node_text(alias, &self.src).to_string(), None),
                "aliased_import" => {
                    let name_node = alias.child_by_field_name("name");
                    let alias_node = alias.child_by_field_name("alias");
                    (
                        name_node
                            .map(|n| node_text(n, &self.src).to_string())
                            .unwrap_or_default(),
                        alias_node.map(|a| node_text(a, &self.src).to_string()),
                    )
                }
                _ => continue,
            };
            let bound = asname.clone().unwrap_or_else(|| imported.clone());
            if let Some(absolute) = &absolute {
                // `from pkg import sub` then `sub.util.name`.
                self.module_paths
                    .insert(bound.clone(), format!("{absolute}/{imported}"));
            }
            let exporter_submodule = self
                .exporters
                .borrow()
                .intersection(&targets)
                .any(|t| submodule_of(t, &imported));
            if exporter_submodule {
                // `from pkg import util`: a module whose attribute is renamed.
                self.module_prefixes.insert(bound.clone());
            } else if imported == self.name && from_exporter {
                // The imported name itself, whatever it is bound as locally.
                let name_node = alias.child_by_field_name("name").unwrap_or(alias);
                self.fixed.push(Occ {
                    line: node_line(name_node),
                    col: self
                        .src
                        .char_col(node_line(name_node), node_byte_col(name_node)),
                    site: "import".to_string(),
                    replacement: None,
                });
                if bound == self.name {
                    self.bind(scope, true);
                    if let Some(alias_node) = alias.child_by_field_name("alias") {
                        self.use_at(
                            scope,
                            node_line(alias_node),
                            node_byte_col(alias_node),
                            "import",
                        );
                    }
                }
                continue;
            }
            if bound == self.name {
                // Something else bound under the name. Its local alias can
                // follow a consistent rename; the imported name cannot.
                self.bind(scope, false);
                if let Some(alias_node) = alias.child_by_field_name("alias") {
                    self.use_at(
                        scope,
                        node_line(alias_node),
                        node_byte_col(alias_node),
                        "import",
                    );
                }
            }
        }
    }

    fn visit_name(&mut self, node: Node, scope: usize, bind: bool) {
        if node_text(node, &self.src) != self.name {
            return;
        }
        let site = if self.called.contains(&node.id()) {
            "call"
        } else {
            "reference"
        };
        let mut target_scope = scope;
        if bind {
            self.bind(scope, false);
        } else if self.scopes[scope].kind == PyScopeKind::Class && !self.scopes[scope].bound_yet {
            // A class body reads names dynamically: before the class binds
            // the name, `x = f(name)` reads the outer one.
            target_scope = self.outside_class(scope);
        }
        self.use_at(target_scope, node_line(node), node_byte_col(node), site);
    }
}

/// The `def`/`class` named `name` at `line`, and where it lives.
///
/// The place is `"module"`, `"function"` (nested in a function) or `"class"`
/// (a method or nested class, reached as an attribute).
fn py_find_definition<'t>(
    tree: &'t Tree,
    src: &Source,
    name: &str,
    line: i64,
) -> Option<((usize, usize), &'static str)> {
    let root = tree.root_node();
    let mut stack: Vec<(Node<'t>, &'static str)> = vec![(root, "module")];
    while let Some((current, place)) = stack.pop() {
        for child in current.named_children(&mut current.walk()) {
            let (def, wrapper) = if child.kind() == "decorated_definition" {
                (child.child_by_field_name("definition"), true)
            } else if child.kind() == "function_definition" || child.kind() == "class_definition" {
                (Some(child), false)
            } else {
                (None, false)
            };
            let Some(def) = def else {
                // Statements carry nested definitions.
                if matches!(
                    child.kind(),
                    "block"
                        | "if_statement"
                        | "elif_clause"
                        | "else_clause"
                        | "for_statement"
                        | "while_statement"
                        | "try_statement"
                        | "except_clause"
                        | "finally_clause"
                        | "with_statement"
                        | "match_statement"
                        | "case_clause"
                ) {
                    stack.push((child, place));
                }
                continue;
            };
            let Some(name_node) = def.child_by_field_name("name") else {
                continue;
            };
            // Decorators, annotations and modifiers can start a definition
            // above the line that names it.
            let first = node_line(if wrapper { child } else { def });
            let def_line = node_line(name_node);
            if node_text(name_node, src) == name && first <= line && line <= def_line {
                return Some(((def.start_byte(), def.end_byte()), place));
            }
            stack.push((
                child,
                if def.kind() == "class_definition" {
                    "class"
                } else {
                    "function"
                },
            ));
        }
    }
    None
}

/// Exact sites for a Python function or class reached by its name.
///
/// Covers the defining module and, for a module-level symbol, every module
/// that imports it -- directly, through a package that re-exports it, or
/// through `import module` and attribute access -- and every module in
/// `call_files` (those with a call edge to the bare name), where a call such
/// as `pkg.util.name()` after `import pkg`, or through a module bound by
/// `importlib`, reaches it without an import that names it. Returns `None`
/// when the symbol is a method (reached as an attribute, so only the graph's
/// call sites can find it) or the source cannot be parsed; the caller then
/// falls back to the graph.
fn python_rename_sites(
    conn: &Connection,
    node: &TargetNode,
    sources: &Sources,
    call_files: &HashSet<String>,
) -> Option<HashMap<String, Vec<Occ>>> {
    let name = node.name.clone();
    let home = node.file_path.clone();
    if !is_py_path(&home) {
        return None;
    }
    let home_source = sources.get(&home)?;
    let home_tree = python_tree(&home_source)?;
    let (def_range, place) = py_find_definition(
        &home_tree,
        &home_source,
        &name,
        node.line_start.unwrap_or(0),
    )?;
    if place == "class" {
        return None;
    }

    let mut results: HashMap<String, Vec<Occ>> = HashMap::new();
    let exporters: Rc<RefCell<HashSet<String>>> =
        Rc::new(RefCell::new(HashSet::from([home.clone()])));

    // Scans one module; `None` when its source cannot be parsed.
    #[allow(clippy::too_many_arguments)]
    fn scan(
        conn: &Connection,
        sources: &Sources,
        exporters: &Rc<RefCell<HashSet<String>>>,
        name: &str,
        def_range: Option<(usize, usize)>,
        home: &str,
        path: &str,
        results: &mut HashMap<String, Vec<Occ>>,
    ) -> Option<bool> {
        let src = sources.get(path)?;
        let parsed = python_tree(&src)?;
        let import_targets = if path != home {
            import_targets_by_line(conn, path)
        } else {
            HashMap::new()
        };
        let mut scanner = PyScan::new(
            src,
            name.to_string(),
            def_range,
            import_targets,
            Rc::clone(exporters),
        );
        let (found, exports) = scanner.run(&parsed);
        results.insert(path.to_string(), found);
        Some(exports)
    }

    let home_exports = scan(
        conn,
        sources,
        &exporters,
        &name,
        Some(def_range),
        &home,
        &home,
        &mut results,
    );
    // A nested function is invisible outside its module.
    if !home_exports.unwrap_or(false) || place != "module" {
        return if results.contains_key(&home) {
            Some(results)
        } else {
            None
        };
    }

    let mut pending: VecDeque<String> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    let enqueue = |path: String, pending: &mut VecDeque<String>, queued: &mut HashSet<String>| {
        if queued.insert(path.clone()) {
            pending.push_back(path);
        }
    };
    for path in importer_files(conn, &home) {
        enqueue(path, &mut pending, &mut queued);
    }
    for edge in edges_by_target(conn, &node.qualified_name) {
        if edge.kind == "IMPORTS_FROM" {
            enqueue(edge.file_path, &mut pending, &mut queued);
        }
    }
    for path in call_files {
        enqueue(path.clone(), &mut pending, &mut queued);
    }

    while let Some(path) = pending.pop_front() {
        queued.remove(&path);
        if path == home || !is_py_path(&path) {
            continue;
        }
        let Some(src) = sources.get(&path) else {
            continue;
        };
        let marker = name.as_bytes();
        let spells_name = src
            .data
            .windows(marker.len())
            .any(|window| window == marker);
        if !spells_name && !STAR_IMPORT_RE.is_match(&src.data) {
            // Cannot name the symbol, so cannot import or re-export it.
            results.entry(path).or_default();
            continue;
        }
        let Some(exports) = scan(
            conn,
            sources,
            &exporters,
            &name,
            None,
            &home,
            &path,
            &mut results,
        ) else {
            continue;
        };
        if exports && !exporters.borrow().contains(&path) {
            // This module now re-exports the symbol: its importers follow.
            exporters.borrow_mut().insert(path.clone());
            for importer in importer_files(conn, &path) {
                enqueue(importer, &mut pending, &mut queued);
            }
        }
    }
    Some(results)
}

// ---------------------------------------------------------------------------
// Lexical fallback: the graph's line, the name as a code token
// ---------------------------------------------------------------------------

fn ts_is_name_leaf(kind: &str) -> bool {
    kind.contains("identifier") || kind == "name" || kind == "constant"
}

/// The row where the call that `leaf` names as its callee starts.
///
/// `None` when `leaf` is not a callee: an argument, or a name in a statement
/// that is not a call.
fn ts_call_row(leaf: Node) -> Option<usize> {
    let mut current = leaf.parent();
    while let Some(node) = current {
        let kind = node.kind();
        if kind.contains("argument") {
            return None;
        }
        if kind.contains("call") || kind.contains("invocation") {
            return Some(node.start_position().row);
        }
        if kind.ends_with("statement")
            || kind.ends_with("declaration")
            || kind.ends_with("declarator")
            || kind == "program"
        {
            return None;
        }
        current = node.parent();
    }
    None
}

/// Whether bytes `start:end` of `row` lie in a comment or a string.
///
/// Code embedded in a string (`"$(name)"` in a shell script, `"#{name}"`) is
/// code: the walk stops at the substitution or interpolation.
fn ts_in_comment_or_string(tree: &Tree, row: usize, start: usize, end: usize) -> bool {
    let root = tree.root_node();
    let Some(current) = root.descendant_for_point_range(
        tree_sitter::Point { row, column: start },
        tree_sitter::Point { row, column: end },
    ) else {
        return false;
    };
    let mut current = Some(current);
    while let Some(node) = current {
        let kind = node.kind();
        if kind.contains("substitution") || kind.contains("interpolation") {
            return false;
        }
        if kind.contains("comment") || kind.contains("string") {
            return true;
        }
        current = node.parent();
    }
    false
}

/// `(line, 0-based char col, is_attribute)` for every code identifier spelling
/// `name`, replacing the CRG's tokenize-based `python_name_tokens`. Comments
/// and strings never match; a keyword-argument's name does, matching the
/// tokenize behaviour the CRG falls back to.
fn python_name_positions(source: &Source, tree: &Tree, name: &str) -> Vec<(i64, i64, bool)> {
    let mut found: Vec<(i64, i64, bool)> = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(current) = stack.pop() {
        let kind = current.kind().to_string();
        let children: Vec<Node> = current.named_children(&mut current.walk()).collect();
        if children.is_empty() {
            if kind == "identifier" && node_text(current, source) == name {
                let line = node_line(current);
                let is_attribute = current.parent().is_some_and(|p| p.kind() == "attribute")
                    && current
                        .parent()
                        .and_then(|p| p.child_by_field_name("attribute"))
                        .is_some_and(|a| a.id() == current.id());
                found.push((
                    line,
                    source.char_col(line, node_byte_col(current)),
                    is_attribute,
                ));
            }
            continue;
        }
        // Source order.
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Calls of `name`, keyed by the line their call expression starts on.
///
/// The parser dates a call edge by that line, so a call chained over several
/// lines (`(obj  # comment` then `.name())`) sits on the receiver's line while
/// the name is on a later one.
fn python_call_positions(
    source: &Source,
    tree: &Tree,
    name: &str,
) -> HashMap<i64, Vec<(i64, i64, bool)>> {
    let mut calls: HashMap<i64, Vec<(i64, i64, bool)>> = HashMap::new();
    let mut stack = vec![tree.root_node()];
    while let Some(current) = stack.pop() {
        for child in current
            .named_children(&mut current.walk())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            stack.push(child);
        }
        if current.kind() != "call" {
            continue;
        }
        let Some(func) = current.child_by_field_name("function") else {
            continue;
        };
        let (line, col, is_attribute) = if func.kind() == "identifier" {
            (node_line(func), node_byte_col(func), false)
        } else if func.kind() == "attribute" {
            let Some(attr) = func.child_by_field_name("attribute") else {
                continue;
            };
            if node_text(attr, source) != name {
                continue;
            }
            (node_line(attr), node_byte_col(attr), true)
        } else {
            continue;
        };
        if node_text(
            if func.kind() == "identifier" {
                func
            } else {
                func.child_by_field_name("attribute").unwrap()
            },
            source,
        ) != name
        {
            continue;
        }
        let key = node_line(current);
        calls
            .entry(key)
            .or_default()
            .push((line, source.char_col(line, col), is_attribute));
    }
    calls
}

/// The name as a code token on each of `lines` (line -> site).
///
/// Python files are read through their tree-sitter grammar and other files
/// too, so a comment, a string or a longer identifier never matches. A call
/// the parser dates by the line its expression starts on (a chain split over
/// several lines) is found where its name is. `mode` `"attribute"` keeps only
/// `x.name` (Python) and `"bare"` only the plain name. In a file that has no
/// grammar, a line where no token spells the name falls back to the first
/// whole-word match outside comments and strings, so a grammar that hides
/// embedded code (a Vue template, a notebook) still gets its edit.
fn lexical_sites(
    sources: &Sources,
    source: &Source,
    lines: &HashMap<i64, String>,
    name: &str,
    new_name: &str,
    mode: &str,
) -> Vec<Occ> {
    let mut found: Vec<Occ> = Vec::new();
    let mut tokened: HashSet<i64> = HashSet::new();
    let path = source.path.clone();
    if is_py_path(&path) {
        if let Some(tree) = python_tree(source) {
            // Every name is a token, so a line without one has none to rename.
            tokened.extend(lines.keys().copied());
            let tokens = python_name_positions(source, &tree, name);
            let mut hits: Vec<(i64, i64, bool, String)> = tokens
                .into_iter()
                .filter(|(line, _col, _attr)| lines.contains_key(line))
                .map(|(line, col, attr)| (line, col, attr, lines[&line].clone()))
                .collect();
            let calls = python_call_positions(source, &tree, name);
            for start in lines.keys() {
                if let Some(items) = calls.get(start) {
                    hits.extend(
                        items
                            .iter()
                            .map(|(line, col, attr)| (*line, *col, *attr, lines[start].clone())),
                    );
                }
            }
            for (line, col, is_attribute, site) in hits {
                if mode == "any" || (mode == "attribute") == is_attribute {
                    found.push(Occ {
                        line,
                        col,
                        site,
                        replacement: None,
                    });
                }
            }
        }
    } else if let Some(tree) = sources.tree(&path)
        && !lines.is_empty()
    {
        {
            let mut stack = vec![tree.root_node()];
            while let Some(current) = stack.pop() {
                let children: Vec<Node> = current.named_children(&mut current.walk()).collect();
                if children.is_empty() {
                    let kind = current.kind();
                    if !ts_is_name_leaf(kind) || node_text(current, source) != name {
                        continue;
                    }
                    let line = node_line(current);
                    let site_line = if lines.contains_key(&line) {
                        Some(line)
                    } else {
                        ts_call_row(current).and_then(|row| {
                            let candidate = row as i64 + 1;
                            if lines.contains_key(&candidate) {
                                Some(candidate)
                            } else {
                                None
                            }
                        })
                    };
                    let Some(site_line) = site_line else {
                        continue;
                    };
                    tokened.insert(site_line);
                    if mode == "bare" && kind == "property_identifier" {
                        continue; // `x.name` or a `name:` key, not the binding
                    }
                    let replacement = if kind == "shorthand_property_identifier" {
                        Some(format!("{name}: {new_name}"))
                    } else {
                        None
                    };
                    let col = source.char_col(line, node_byte_col(current));
                    found.push(Occ {
                        line,
                        col,
                        site: lines[&site_line].clone(),
                        replacement,
                    });
                    continue;
                }
                // Source order.
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
        }
    }

    // Whole-word fallback on the lines the graph knows, for files without a
    // usable token walk (an unparseable Python file, or a language without a
    // grammar here; without a grammar the whole-word match is unchecked, as
    // in the CRG).
    let fallback_tree = if tokened.len() < lines.len() {
        sources.tree(&path)
    } else {
        None
    };
    for (line, site) in lines {
        if tokened.contains(line) {
            continue;
        }
        let text = source.line(*line).to_string();
        for (char_col, byte_col) in word_match_cols(&text, name, 0) {
            if let Some(tree) = &fallback_tree {
                let end = byte_col + name.len();
                if ts_in_comment_or_string(tree, (*line - 1) as usize, byte_col, end) {
                    continue;
                }
            }
            found.push(Occ {
                line: *line,
                col: char_col as i64,
                site: site.clone(),
                replacement: None,
            });
            break;
        }
    }
    found
}

/// The definition's name as a code token, searching past decorators.
fn locate_definition(
    sources: &Sources,
    source: &Source,
    node: &TargetNode,
    new_name: &str,
) -> Option<Occ> {
    let start = node.line_start?;
    let end = node.line_end.unwrap_or(start);
    let last = start.max(end.min(start + DEF_SEARCH_LINES));
    let mut lines: HashMap<i64, String> = HashMap::new();
    for line in start..=last {
        lines.insert(line, "definition".to_string());
    }
    let mut hits = lexical_sites(sources, source, &lines, &node.name, new_name, "any");
    hits.sort_by_key(|h| (h.line, h.col));
    hits.into_iter().next()
}

// ---------------------------------------------------------------------------
// JavaScript / TypeScript
// ---------------------------------------------------------------------------

static JS_NAME_LEAVES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "identifier",
        "type_identifier",
        "shorthand_property_identifier",
        "shorthand_property_identifier_pattern",
    ])
});

/// A JS/TS identifier is a declaration when it fills one of these fields...
static JS_DECLARATION_FIELDS: LazyLock<HashMap<&'static str, Vec<&'static str>>> =
    LazyLock::new(|| {
        HashMap::from([
            ("variable_declarator", vec!["name"]),
            ("function_declaration", vec!["name"]),
            ("function_signature", vec!["name"]),
            ("generator_function_declaration", vec!["name"]),
            ("function_expression", vec!["name"]),
            ("function", vec!["name"]),
            ("generator_function", vec!["name"]),
            ("class_declaration", vec!["name"]),
            ("abstract_class_declaration", vec!["name"]),
            ("class", vec!["name"]),
            ("interface_declaration", vec!["name"]),
            ("type_alias_declaration", vec!["name"]),
            ("enum_declaration", vec!["name"]),
            ("type_parameter", vec!["name"]),
            ("required_parameter", vec!["pattern"]),
            ("optional_parameter", vec!["pattern"]),
            ("arrow_function", vec!["parameter"]),
            ("catch_clause", vec!["parameter"]),
            ("assignment_pattern", vec!["left"]),
            ("pair_pattern", vec!["value"]),
            ("for_in_statement", vec!["left"]),
        ])
    });

/// ...or sits directly inside one of these.
static JS_DECLARATION_PARENTS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "formal_parameters",
        "array_pattern",
        "rest_pattern",
        "import_clause",
        "namespace_import",
    ])
});

/// Where a JS/TS declaration is visible: `var` and parameters to the
/// function, `let`/`const`/`function`/`class` to the enclosing block.
static JS_FUNCTION_SCOPES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "program",
        "function_declaration",
        "function_expression",
        "function",
        "arrow_function",
        "method_definition",
        "generator_function_declaration",
        "generator_function",
    ])
});

static JS_BLOCK_SCOPES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let mut scopes: HashSet<&'static str> = JS_FUNCTION_SCOPES.clone();
    scopes.extend([
        "statement_block",
        "for_statement",
        "for_in_statement",
        "catch_clause",
        "class_body",
        "switch_body",
    ]);
    scopes
});

static JS_NAMED_EXPRESSIONS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "function_expression",
        "function",
        "generator_function",
        "class",
    ])
});

fn ts_same(a: Option<Node>, b: Option<Node>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a.start_byte(), a.end_byte()) == (b.start_byte(), b.end_byte()),
        _ => false,
    }
}

fn ts_string_value(node: Node, source: &Source) -> String {
    let text = node_text(node, source).to_string();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'"' | b'\'' | b'`') {
        text[1..text.len() - 1].to_string()
    } else {
        text
    }
}

/// The specifier string of `import('./m')` or `require('./m')`.
fn js_module_call_spec<'t>(node: Option<Node<'t>>, source: &Source) -> Option<Node<'t>> {
    let node = node?;
    if node.kind() != "call_expression" {
        return None;
    }
    let func = node.child_by_field_name("function")?;
    let func_text = node_text(func, source);
    if !(func.kind() == "import" || (func.kind() == "identifier" && func_text == "require")) {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = args.named_children(&mut args.walk()).next()?;
    if first.kind() == "string" {
        Some(first)
    } else {
        None
    }
}

fn js_is_declaration(leaf: Node) -> bool {
    if leaf.kind() == "shorthand_property_identifier_pattern" {
        return true;
    }
    let Some(parent) = leaf.parent() else {
        return false;
    };
    if JS_DECLARATION_PARENTS.contains(parent.kind()) {
        return true;
    }
    JS_DECLARATION_FIELDS
        .get(parent.kind())
        .is_some_and(|fields| {
            fields
                .iter()
                .any(|field| ts_same(parent.child_by_field_name(field), Some(leaf)))
        })
}

/// The nearest strict ancestor of one of `kinds`, else the outermost node.
fn ts_ancestor<'t>(node: Node<'t>, kinds: &HashSet<&'static str>) -> Node<'t> {
    let mut current = node.parent();
    let mut last = node;
    while let Some(node) = current {
        if kinds.contains(node.kind()) {
            return node;
        }
        last = node;
        current = node.parent();
    }
    last
}

fn node_range(node: Node) -> (usize, usize) {
    (node.start_byte(), node.end_byte())
}

/// The syntax node whose extent a JS/TS declaration is visible in.
fn js_declaration_scope(leaf: Node) -> (usize, usize) {
    let mut child = leaf;
    let mut current = leaf.parent();
    while let Some(node) = current {
        let kind = node.kind();
        if kind == "formal_parameters" {
            return node
                .parent()
                .map(node_range)
                .unwrap_or_else(|| node_range(node));
        }
        if kind == "arrow_function" && ts_same(node.child_by_field_name("parameter"), Some(child)) {
            return node_range(node);
        }
        if kind == "catch_clause" || kind == "for_in_statement" {
            return node_range(node);
        }
        if kind == "variable_declarator" {
            if let Some(declaration) = node.parent()
                && declaration.kind() == "variable_declaration"
            {
                // `var` hoists
                return node_range(ts_ancestor(declaration, &JS_FUNCTION_SCOPES));
            }
            return node_range(ts_ancestor(node, &JS_BLOCK_SCOPES));
        }
        if JS_NAMED_EXPRESSIONS.contains(kind)
            && ts_same(node.child_by_field_name("name"), Some(child))
        {
            // a named function/class expression sees only itself
            return node_range(node);
        }
        if JS_DECLARATION_FIELDS.contains_key(kind)
            && ts_same(node.child_by_field_name("name"), Some(child))
        {
            return node_range(ts_ancestor(node, &JS_BLOCK_SCOPES));
        }
        if kind == "import_statement" || kind == "program" {
            return node_range(ts_ancestor(node, &HashSet::from(["program"])));
        }
        child = node;
        current = node.parent();
    }
    node_range(child)
}

/// Files a module specifier (a string node) resolves to.
fn resolve_js_module(from_file: &str, spec: &str) -> Option<String> {
    // Relative specifiers only: tsconfig path aliases and workspace packages
    // are not resolved here (documented divergence from the CRG resolver).
    if !spec.starts_with('.') {
        return None;
    }
    let caller_dir = Path::new(from_file).parent().unwrap_or(Path::new("/"));
    let base = caller_dir.join(spec);
    if base.is_file() {
        return base
            .canonicalize()
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"));
    }
    for ext in [".ts", ".tsx", ".js", ".jsx", ".vue", ".mts", ".cts"] {
        let target = PathBuf::from(format!("{}{}", base.to_string_lossy(), ext));
        if target.is_file() {
            return target
                .canonicalize()
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"));
        }
    }
    // ESM/NodeNext writes `./foo.js` for a file that is `foo.ts` on disk.
    let suffix = base
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let substitutions: &[(&str, &[&str])] = &[
        (".js", &[".ts", ".tsx", ".jsx"]),
        (".jsx", &[".ts", ".tsx"]),
        (".mjs", &[".mts", ".ts", ".tsx"]),
        (".cjs", &[".cts", ".ts", ".tsx"]),
    ];
    if let Some((_, exts)) = substitutions.iter().find(|(s, _)| *s == suffix) {
        let stem = base.with_extension("");
        for ext in *exts {
            let target = PathBuf::from(format!("{}{}", stem.to_string_lossy(), ext));
            if target.is_file() {
                return target
                    .canonicalize()
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    if base.is_dir() {
        for ext in [".ts", ".tsx", ".js", ".jsx", ".vue", ".mts", ".cts"] {
            let target = base.join(format!("index{}", ext));
            if target.is_file() {
                return target
                    .canonicalize()
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    None
}

/// Import, export and reference sites of one name in one JS/TS module.
///
/// Each declaration of the name is visible in a syntax range (a function, a
/// block, the module). A plain occurrence belongs to the innermost range
/// containing it, so a parameter or local that reuses the name shadows the
/// symbol inside its own function and nowhere else.
struct JsScan {
    src: Rc<Source>,
    name: String,
    new_name: String,
    def_lines: Option<(i64, i64)>,
    import_targets: HashMap<i64, HashSet<String>>,
    exporters: Rc<RefCell<HashSet<String>>>,
    from_file: String,
    renames: Vec<Occ>,
    /// Plain occurrences, decided once every declaration is known:
    /// (occurrence, start byte, end byte, a local `export { name }`).
    plain: Vec<(Occ, usize, usize, bool)>,
    /// (line, column) of plain occurrences bound by another declaration
    /// (a default import, a `require` destructuring, a local): the graph's
    /// call edges must not rename them either.
    kept: HashSet<(i64, i64)>,
    /// Declaration ranges: (start byte, end byte, is the renamed symbol).
    scopes: Vec<(usize, usize, bool)>,
    /// `obj.name` uses: (obj text, obj's start byte, the name's line, col).
    members: Vec<(String, usize, i64, usize)>,
    /// Names bound to an exporting module's namespace, and the byte ranges
    /// they are bound in.
    prefixes: HashMap<String, Vec<(usize, usize)>>,
    barrels: HashSet<String>,
    reexports: bool,
    local_export: bool,
    found_definition: bool,
    /// `export function name`: the module exports the symbol under its name
    /// (a default export is `default`, whatever it is called).
    exported_definition: bool,
    commonjs: bool,
    root_range: (usize, usize),
}

impl JsScan {
    fn new(
        src: Rc<Source>,
        name: String,
        new_name: String,
        def_lines: Option<(i64, i64)>,
        import_targets: HashMap<i64, HashSet<String>>,
        exporters: Rc<RefCell<HashSet<String>>>,
        from_file: String,
    ) -> JsScan {
        JsScan {
            src,
            name,
            new_name,
            def_lines,
            import_targets,
            exporters,
            from_file,
            renames: Vec::new(),
            plain: Vec::new(),
            kept: HashSet::new(),
            scopes: Vec::new(),
            members: Vec::new(),
            prefixes: HashMap::new(),
            barrels: HashSet::new(),
            reexports: false,
            local_export: false,
            found_definition: false,
            exported_definition: false,
            commonjs: false,
            root_range: (0, 0),
        }
    }

    fn occurrence(&self, line: i64, byte_col: usize, site: &str, new: Option<String>) -> Occ {
        Occ {
            line,
            col: self.src.char_col(line, byte_col),
            site: site.to_string(),
            replacement: new,
        }
    }

    fn declare(&mut self, range: (usize, usize), target: bool) {
        self.scopes.push((range.0, range.1, target));
    }

    fn text(&self, node: Node) -> String {
        node_text(node, &self.src).to_string()
    }

    fn resolve(&self, spec: &str) -> Option<String> {
        resolve_js_module(&self.from_file, spec)
    }

    fn statement_targets(&self, statement: Node) -> HashSet<String> {
        let line = node_line(statement);
        let mut targets = self.import_targets.get(&line).cloned().unwrap_or_default();
        if targets.is_empty()
            && let Some(source) = statement.child_by_field_name("source")
            && let Some(resolved) = self.resolve(&ts_string_value(source, &self.src))
        {
            targets.insert(resolved);
        }
        targets
    }

    fn module_targets(&self, spec: Node) -> HashSet<String> {
        if let Some(resolved) = self.resolve(&ts_string_value(spec, &self.src)) {
            return HashSet::from([resolved]);
        }
        self.import_targets
            .get(&(node_line(spec)))
            .cloned()
            .unwrap_or_default()
    }

    fn run(&mut self, root: Node) {
        self.root_range = node_range(root);
        let mut stack = vec![root];
        while let Some(current) = stack.pop() {
            let kind = current.kind().to_string();
            if kind == "import_statement" {
                self.visit_import(current);
                continue;
            }
            if kind == "export_statement" && current.child_by_field_name("source").is_some() {
                self.visit_reexport(current);
                continue;
            }
            if kind == "variable_declarator" {
                self.visit_module_value(current);
            }
            if kind == "call_expression" {
                self.visit_import_then(current);
            }
            if kind == "member_expression" || kind == "nested_identifier" {
                let mut obj = current.child_by_field_name("object");
                let mut prop = current.child_by_field_name("property");
                if obj.is_none() && current.named_child_count() == 2 {
                    let named: Vec<Node> = current.named_children(&mut current.walk()).collect();
                    if named.len() == 2 {
                        obj = Some(named[0]);
                        prop = Some(named[1]);
                    }
                }
                if let (Some(obj), Some(prop)) = (obj, prop) {
                    if obj.kind() == "identifier" && self.text(prop) == self.name {
                        self.members.push((
                            self.text(obj),
                            obj.start_byte(),
                            node_line(prop),
                            node_byte_col(prop),
                        ));
                    }
                    if obj.kind() == "identifier"
                        && (self.text(obj) == "exports"
                            || (self.text(obj) == "module" && self.text(prop) == "exports"))
                    {
                        self.commonjs = true;
                    }
                    // `x.name` is a property of x, never the binding.
                    stack.push(obj);
                    continue;
                }
            }
            let children: Vec<Node> = current.children(&mut current.walk()).collect();
            if children.is_empty() {
                if JS_NAME_LEAVES.contains(current.kind()) && self.text(current) == self.name {
                    self.visit_name(current);
                }
                continue;
            }
            // Source order: the definition is the first declaration of the
            // name in its line window, before any local that reuses it.
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }

        let members = std::mem::take(&mut self.members);
        for (obj_name, obj_start, line, col) in members {
            if self.prefixes.get(&obj_name).is_some_and(|ranges| {
                ranges
                    .iter()
                    .any(|(s, e)| *s <= obj_start && obj_start < *e)
            }) {
                self.renames
                    .push(self.occurrence(line, col, "attribute", None));
            }
        }
        let plain = std::mem::take(&mut self.plain);
        for (occurrence, start, end, exported) in plain {
            match self.resolves_to_symbol(start, end) {
                Some(true) => {
                    self.local_export = self.local_export || exported;
                    self.renames.push(occurrence);
                }
                Some(false) => {
                    self.kept.insert((occurrence.line, occurrence.col));
                }
                None => {}
            }
        }
    }

    /// Whether the innermost declaration around a range is the symbol.
    ///
    /// `None` when no declaration of the name is in scope there.
    fn resolves_to_symbol(&self, start: usize, end: usize) -> Option<bool> {
        let mut best: Option<(usize, bool)> = None;
        for (scope_start, scope_end, target) in &self.scopes {
            if *scope_start <= start && end <= *scope_end {
                let size = scope_end - scope_start;
                // On a tie the other declaration wins: renaming is the risk.
                let better = match best {
                    None => true,
                    Some((best_size, best_target)) => {
                        size < best_size || (size == best_size && !target && best_target)
                    }
                };
                if better {
                    best = Some((size, *target));
                }
            }
        }
        best.map(|(_, target)| target)
    }

    fn bound(&self) -> bool {
        self.scopes.iter().any(|(_, _, target)| *target)
    }

    fn exports_by_name(&self) -> bool {
        self.reexports || self.local_export || self.exported_definition
    }

    /// Importers of this module name the symbol as the rename changes it.
    ///
    /// A CommonJS home keeps its key (`module.exports = { name: new }`), so
    /// its importers keep the old name; any other home is taken to export the
    /// name, as an import of it would be an error otherwise.
    fn exports(&self) -> bool {
        self.exports_by_name() || (self.def_lines.is_some() && !self.commonjs)
    }

    fn visit_name(&mut self, leaf: Node) {
        if js_is_declaration(leaf) {
            let line = node_line(leaf);
            let is_target = self
                .def_lines
                .is_some_and(|(first, last)| line >= first && line <= last)
                && !self.found_definition;
            if is_target {
                self.found_definition = true;
                let export = ts_ancestor(leaf, &HashSet::from(["export_statement"]));
                self.exported_definition = export.kind() == "export_statement"
                    && !export
                        .children(&mut export.walk())
                        .any(|c| c.kind() == "default");
                self.renames
                    .push(self.occurrence(line, node_byte_col(leaf), "definition", None));
            }
            self.declare(js_declaration_scope(leaf), is_target);
            return;
        }
        let mut replacement = None;
        let mut site = "reference";
        let mut exported = false;
        let parent = leaf.parent();
        if leaf.kind() == "shorthand_property_identifier" {
            // `{ name }` is `{ name: name }`: keep the key, rename the value.
            replacement = Some(format!("{}: {}", self.name, self.new_name));
        } else if parent.is_some_and(|p| p.kind() == "export_specifier") {
            let specifier = parent.unwrap();
            let name = specifier.child_by_field_name("name");
            let alias = specifier.child_by_field_name("alias");
            let same = ts_same(name, Some(leaf));
            let name_is_other = name.map(|n| self.text(n) != self.name).unwrap_or(true);
            if !same && name_is_other {
                return; // `export { other as name }` exports something else
            }
            site = "export";
            exported = alias.is_none() || alias.is_some_and(|a| self.text(a) == self.name);
        }
        self.plain.push((
            self.occurrence(node_line(leaf), node_byte_col(leaf), site, replacement),
            leaf.start_byte(),
            leaf.end_byte(),
            exported,
        ));
    }

    fn namespace(&mut self, ident: &str, targets: HashSet<String>, scope: (usize, usize)) {
        // Bind `ident` to a module namespace within `scope`.
        //
        // A module that is not (yet) known to export the symbol is a barrel
        // candidate: if it turns out to re-export it, this file is scanned
        // again and `ident.name` is renamed then.
        let is_exporter = !self
            .exporters
            .borrow()
            .intersection(&targets)
            .collect::<HashSet<_>>()
            .is_empty();
        if is_exporter {
            self.prefixes
                .entry(ident.to_string())
                .or_default()
                .push(scope);
        } else {
            self.barrels.extend(targets);
        }
    }

    /// `const ns = await import('./m')` or `const ns = require('./m')`.
    fn visit_module_value(&mut self, declarator: Node) {
        let Some(ident) = declarator.child_by_field_name("name") else {
            return;
        };
        let Some(mut value) = declarator.child_by_field_name("value") else {
            return;
        };
        if ident.kind() != "identifier" {
            return;
        }
        if value.kind() == "await_expression" && value.named_child_count() == 1 {
            value = value
                .named_children(&mut value.walk())
                .next()
                .unwrap_or(value);
        }
        if let Some(spec) = js_module_call_spec(Some(value), &self.src) {
            let targets = self.module_targets(spec);
            let scope = js_declaration_scope(ident);
            let ident_text = self.text(ident);
            self.namespace(&ident_text, targets, scope);
        }
    }

    /// `import('./m').then((ns) => ns.name())`.
    fn visit_import_then(&mut self, call: Node) {
        let Some(func) = call.child_by_field_name("function") else {
            return;
        };
        if func.kind() != "member_expression" {
            return;
        }
        let prop = func.child_by_field_name("property");
        let spec = js_module_call_spec(func.child_by_field_name("object"), &self.src);
        let args = call.child_by_field_name("arguments");
        if spec.is_none()
            || !prop.is_some_and(|p| self.text(p) == "then")
            || !args.is_some_and(|a| a.named_child_count() > 0)
        {
            return;
        }
        let callback = args
            .unwrap()
            .named_children(&mut args.unwrap().walk())
            .next()
            .unwrap();
        if !matches!(
            callback.kind(),
            "arrow_function" | "function_expression" | "function"
        ) {
            return;
        }
        let mut param = callback.child_by_field_name("parameter");
        if param.is_none()
            && let Some(params) = callback.child_by_field_name("parameters")
            && let Some(first) = params.named_children(&mut params.walk()).next()
        {
            param = if first.kind() == "required_parameter" || first.kind() == "optional_parameter"
            {
                first.child_by_field_name("pattern")
            } else {
                Some(first)
            };
        }
        if let Some(param) = param
            && param.kind() == "identifier"
        {
            let targets = self.module_targets(spec.unwrap());
            let ident_text = self.text(param);
            self.namespace(&ident_text, targets, node_range(callback));
        }
    }

    fn visit_import(&mut self, statement: Node) {
        let targets = self.statement_targets(statement);
        let from_exporter = !self
            .exporters
            .borrow()
            .intersection(&targets)
            .collect::<HashSet<_>>()
            .is_empty();
        let require = statement
            .children(&mut statement.walk())
            .find(|c| c.kind() == "import_require_clause");
        if let Some(require) = require {
            // TypeScript `import ns = require('./m')`.
            let ident = require
                .named_children(&mut require.walk())
                .find(|c| c.kind() == "identifier");
            if let Some(ident) = ident {
                let spec = require.child_by_field_name("source");
                let mut ns_targets = targets.clone();
                if ns_targets.is_empty()
                    && let Some(spec) = spec
                {
                    ns_targets = self.module_targets(spec);
                }
                let ident_text = self.text(ident);
                self.namespace(&ident_text, ns_targets, self.root_range);
                if ident_text == self.name {
                    self.declare(self.root_range, false);
                }
            }
            return;
        }
        let Some(clause) = statement
            .children(&mut statement.walk())
            .find(|c| c.kind() == "import_clause")
        else {
            return;
        };
        for part in clause.named_children(&mut clause.walk()) {
            match part.kind() {
                "identifier" => {
                    if self.text(part) == self.name {
                        self.declare(self.root_range, false); // a default import under the name
                    }
                }
                "namespace_import" => {
                    let ident = part
                        .named_children(&mut part.walk())
                        .find(|c| c.kind() == "identifier");
                    if let Some(ident) = ident {
                        let targets = targets.clone();
                        let ident_text = self.text(ident);
                        self.namespace(&ident_text, targets, self.root_range);
                        if ident_text == self.name {
                            self.declare(self.root_range, false);
                        }
                    }
                }
                "named_imports" => {
                    for spec in part.named_children(&mut part.walk()) {
                        if spec.kind() == "import_specifier" {
                            self.visit_import_specifier(spec, targets.clone(), from_exporter);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_import_specifier(
        &mut self,
        spec: Node,
        targets: HashSet<String>,
        from_exporter: bool,
    ) {
        let name = spec.child_by_field_name("name");
        let alias = spec.child_by_field_name("alias");
        let alias_is_name = alias.is_some_and(|a| self.text(a) == self.name);
        if !name.is_some_and(|n| self.text(n) == self.name) {
            if alias_is_name {
                self.declare(self.root_range, false);
            }
            return;
        }
        if !from_exporter {
            if alias.is_none() || alias_is_name {
                self.declare(self.root_range, false);
            }
            self.barrels.extend(targets);
            return;
        }
        let name = name.unwrap();
        self.renames
            .push(self.occurrence(node_line(name), node_byte_col(name), "import", None));
        if alias.is_none() || alias_is_name {
            self.declare(self.root_range, true);
            if alias_is_name && let Some(alias) = alias {
                self.renames.push(self.occurrence(
                    node_line(alias),
                    node_byte_col(alias),
                    "import",
                    None,
                ));
            }
        }
    }

    fn visit_reexport(&mut self, statement: Node) {
        let targets = self.statement_targets(statement);
        let clause = statement
            .children(&mut statement.walk())
            .find(|c| c.kind() == "export_clause");
        let is_exporter = !self
            .exporters
            .borrow()
            .intersection(&targets)
            .collect::<HashSet<_>>()
            .is_empty();
        if !is_exporter {
            // A barrel re-exporting another barrel: once that one is known to
            // export the symbol, this file is scanned again.
            let spells = clause.is_none_or(|c| {
                c.named_children(&mut c.walk()).any(|spec| {
                    spec.kind() == "export_specifier"
                        && spec
                            .child_by_field_name("name")
                            .is_some_and(|n| self.text(n) == self.name)
                })
            });
            if spells {
                self.barrels.extend(targets);
            }
            return;
        }
        let Some(clause) = clause else {
            if statement
                .children(&mut statement.walk())
                .any(|c| c.kind() == "*")
                && !statement
                    .children(&mut statement.walk())
                    .any(|c| c.kind() == "namespace_export")
            {
                self.reexports = true; // `export * from` passes the name through
            }
            return;
        };
        for spec in clause.named_children(&mut clause.walk()) {
            if spec.kind() != "export_specifier" {
                continue;
            }
            let Some(name) = spec.child_by_field_name("name") else {
                continue;
            };
            if self.text(name) != self.name {
                continue;
            }
            self.renames.push(self.occurrence(
                node_line(name),
                node_byte_col(name),
                "export",
                None,
            ));
            let alias = spec.child_by_field_name("alias");
            match alias {
                None => self.reexports = true,
                Some(alias) => {
                    if self.text(alias) == self.name {
                        self.reexports = true;
                        self.renames.push(self.occurrence(
                            node_line(alias),
                            node_byte_col(alias),
                            "export",
                            None,
                        ));
                    }
                }
            }
        }
    }
}

/// JS/TS files that spell `export { name } from`.
///
/// A re-export carries no graph edge, so a barrel that no file imports the
/// name from by name (a package's public `index.ts`) is found only by reading
/// the files.
fn js_reexport_files(conn: &Connection, sources: &Sources, name: &str, home: &str) -> Vec<String> {
    let marker = name.as_bytes();
    let mut found = Vec::new();
    for path in all_files(conn) {
        if path == home || !sources.language(&path).is_some_and(in_js_family) {
            continue;
        }
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let spells = data.windows(marker.len()).any(|w| w == marker);
        if spells && js_reexport_match(&data, marker) {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// A hand-rolled form of the CRG's
/// `\bexport\s+(?:type\s+)?\{[^}]*?name(?![\w$])[^}]*\}\s*from\b` (the Rust
/// regex crate has no lookbehind).
fn js_reexport_match(data: &[u8], name: &[u8]) -> bool {
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let skip_ws = |mut i: usize, data: &[u8]| -> usize {
        while i < data.len() && (data[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    let mut i = 0usize;
    while i + 6 <= data.len() {
        if &data[i..i + 6] == b"export" && (i == 0 || !is_word(data[i - 1])) {
            let mut j = skip_ws(i + 6, data);
            if data[j..].starts_with(b"type")
                && (j + 4 >= data.len() || (data[j + 4] as char).is_ascii_whitespace())
            {
                j = skip_ws(j + 4, data);
            }
            if let Some(close) = (j < data.len() && data[j] == b'{')
                .then(|| data[j..].iter().position(|b| *b == b'}').map(|p| p + j))
                .flatten()
            {
                {
                    let inner = &data[j + 1..close];
                    let mut k = 0usize;
                    while k + name.len() <= inner.len() {
                        if &inner[k..k + name.len()] == name {
                            let left_ok = k == 0 || !is_word(inner[k - 1]);
                            let right_ok =
                                k + name.len() >= inner.len() || !is_word(inner[k + name.len()]);
                            if left_ok && right_ok {
                                let after = skip_ws(close + 1, data);
                                if data[after..].starts_with(b"from")
                                    && (after + 4 >= data.len() || !is_word(data[after + 4]))
                                {
                                    return true;
                                }
                            }
                        }
                        k += 1;
                    }
                }
            }
            i += 6;
            continue;
        }
        i += 1;
    }
    false
}

/// The part of a finished scan `_rename_edits` consumes.
#[derive(Clone)]
struct JsScanResult {
    renames: Vec<Occ>,
    kept: HashSet<(i64, i64)>,
    bound: bool,
    exports: bool,
    exports_by_name: bool,
    found_definition: bool,
    barrels: HashSet<String>,
}

/// Exact sites for a top-level JS/TS symbol.
///
/// Follows named imports (`import { name }`, `import { name as x }`),
/// namespace objects (`import * as ns`, `import ns = require()`,
/// `const ns = require()`, `await import()` and `import().then`, then
/// `ns.name`), local export lists and re-exporting barrels
/// (`export { name } from`, `export * from`). Re-exports carry no import
/// edge, so barrels are found from the consumers that import through them
/// and, for an exported symbol, by reading the files that spell
/// `export { name } from`. `graph_files` are the files with a call edge to
/// the name; they are scanned too, so a namespace object there is followed.
fn js_rename_sites(
    conn: &Connection,
    node: &TargetNode,
    new_name: &str,
    sources: &Sources,
    graph_files: &HashSet<String>,
) -> Option<HashMap<String, JsScanResult>> {
    let home = node.file_path.clone();
    sources.get(&home)?;
    sources.tree(&home)?;
    let start = node.line_start?;
    let window = (
        start,
        node.line_end.unwrap_or(start).min(start + DEF_SEARCH_LINES),
    );
    // Modules whose export of the name the rename changes; the home module
    // joins once its scan shows it is not CommonJS.
    let exporters: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let mut results: HashMap<String, JsScanResult> = HashMap::new();
    let mut pending: VecDeque<String> = VecDeque::from([home.clone()]);
    let mut queued: HashSet<String> = HashSet::from([home.clone()]);
    let enqueue =
        |paths: Vec<String>, pending: &mut VecDeque<String>, queued: &mut HashSet<String>| {
            for path in paths {
                if queued.insert(path.clone()) {
                    pending.push_back(path);
                }
            }
        };
    enqueue(importer_files(conn, &home), &mut pending, &mut queued);
    let mut graph_files: Vec<String> = graph_files.iter().cloned().collect();
    graph_files.sort();
    enqueue(graph_files, &mut pending, &mut queued);

    while let Some(path) = pending.pop_front() {
        queued.remove(&path);
        if !sources.language(&path).is_some_and(in_js_family) {
            continue;
        }
        let Some(src) = sources.get(&path) else {
            continue;
        };
        let Some(tree) = sources.tree(&path) else {
            continue;
        };
        let mut scan = JsScan::new(
            src,
            node.name.clone(),
            new_name.to_string(),
            if path == home { Some(window) } else { None },
            import_targets_by_line(conn, &path),
            Rc::clone(&exporters),
            path.clone(),
        );
        scan.run(tree.root_node());
        let result = JsScanResult {
            renames: std::mem::take(&mut scan.renames),
            kept: std::mem::take(&mut scan.kept),
            bound: scan.bound(),
            exports: scan.exports(),
            exports_by_name: scan.exports_by_name(),
            found_definition: scan.found_definition,
            barrels: std::mem::take(&mut scan.barrels),
        };
        if path == home {
            if !result.found_definition {
                return None;
            }
            if result.exports_by_name {
                let files = js_reexport_files(conn, sources, &node.name, &home);
                enqueue(files, &mut pending, &mut queued);
            }
        }
        let exports = result.exports;
        let barrels_of_result = result.barrels.clone();
        results.insert(path.clone(), result);
        if exports && !exporters.borrow().contains(&path) {
            exporters.borrow_mut().insert(path.clone());
            let files = importer_files(conn, &path);
            enqueue(files, &mut pending, &mut queued);
            // Consumers already scanned against the old exporter set.
            let recheck: Vec<String> = results
                .iter()
                .filter(|(_p, r)| r.barrels.contains(&path))
                .map(|(p, _)| p.clone())
                .collect();
            enqueue(recheck, &mut pending, &mut queued);
        }
        let mut barrels: Vec<String> = barrels_of_result
            .iter()
            .filter(|b| !exporters.borrow().contains(*b) && !results.contains_key(*b))
            .cloned()
            .collect();
        barrels.sort();
        enqueue(barrels, &mut pending, &mut queued);
    }
    Some(results)
}

// ---------------------------------------------------------------------------
// The preview
// ---------------------------------------------------------------------------

/// Every edit renaming `node`, sorted; `None` if its definition moved.
fn rename_edits(conn: &Connection, node: &TargetNode, new_name: &str) -> Option<Vec<RenameEdit>> {
    let name = node.name.clone();
    let sources = Sources::new();

    // Lines the graph knows about: the definition, and call, reference and
    // symbol-level import edges that target this exact node.
    let mut graph_lines: HashMap<String, HashMap<i64, String>> = HashMap::new();
    let note = |graph_lines: &mut HashMap<String, HashMap<i64, String>>,
                path: String,
                line: i64,
                site: &str| {
        graph_lines
            .entry(path)
            .or_default()
            .entry(line)
            .or_insert_with(|| site.to_string());
    };
    note(
        &mut graph_lines,
        node.file_path.clone(),
        node.line_start.unwrap_or(0),
        "definition",
    );
    let mut resolved_files: HashSet<String> = HashSet::new();
    for edge in edges_by_target(conn, &node.qualified_name) {
        let site = match edge.kind.as_str() {
            "CALLS" => Some("call"),
            "REFERENCES" => Some("reference"),
            "IMPORTS_FROM" => Some("import"),
            _ => None,
        };
        if let Some(site) = site {
            note(&mut graph_lines, edge.file_path.clone(), edge.line, site);
            resolved_files.insert(edge.file_path);
        }
    }

    let language = node.language.clone().unwrap_or_default();
    let mut exact: HashMap<String, Vec<Occ>> = HashMap::new();
    let mut authoritative: HashSet<String> = HashSet::new();
    // Places a scan resolved to another binding of the name.
    let mut kept: HashMap<String, HashSet<(i64, i64)>> = HashMap::new();
    let member = node.parent_name.is_some();
    let mut js_module_symbol = false;
    // A bare-name CALLS edge is a guess about which same-named symbol a call
    // means, but it is the only evidence for a call no import spells. A
    // settled edge named a class, `h.build()` on a `Helper`, and a same-named
    // method of another class is not what it called.
    let bare_edges: Vec<EdgeRow> = bare_call_edges(
        conn,
        &name,
        if language.is_empty() {
            None
        } else {
            Some(&language)
        },
    )
    .into_iter()
    .filter(|edge| edge_admits_bare_target(&edge.extra, node))
    .collect();
    let bare_files: HashSet<String> = bare_edges.iter().map(|e| e.file_path.clone()).collect();
    let python_sites = if language == "python" {
        python_rename_sites(conn, node, &sources, &bare_files)
    } else {
        None
    };

    if let Some(python_sites) = python_sites {
        // The scan read the modules with a call edge to the name as well as
        // those that import it, and resolved each use by scope.
        authoritative.extend(python_sites.keys().cloned());
        exact = python_sites;
    } else {
        for edge in &bare_edges {
            note(&mut graph_lines, edge.file_path.clone(), edge.line, "call");
        }
        if in_js_family(&language) && !member {
            let mut scan_files = resolved_files.clone();
            scan_files.extend(bare_files.iter().cloned());
            if let Some(scans) = js_rename_sites(conn, node, new_name, &sources, &scan_files) {
                js_module_symbol = true;
                for (path, result) in scans {
                    if result.bound {
                        authoritative.insert(path.clone());
                    }
                    kept.insert(path.clone(), result.kept);
                    exact.insert(path, result.renames);
                }
            }
        }
    }

    // A Python method is only ever reached as `something.name`; a JS/TS
    // module-level symbol never is, except through the namespace objects the
    // scan already followed.
    let mode = if language == "python" && member {
        "attribute"
    } else if js_module_symbol {
        "bare"
    } else {
        "any"
    };

    let mut occurrences: HashMap<String, Vec<Occ>> = exact.clone();
    let mut unreadable: HashMap<String, HashMap<i64, String>> = HashMap::new();
    let graph_lines_entries: Vec<(String, HashMap<i64, String>)> = graph_lines
        .iter()
        .map(|(p, s)| (p.clone(), s.clone()))
        .collect();
    for (path, sites) in graph_lines_entries {
        if authoritative.contains(&path) {
            continue;
        }
        let Some(source) = sources.get(&path) else {
            unreadable.insert(path, sites);
            continue;
        };
        let file_occurrences = occurrences.entry(path.clone()).or_default();
        let mut sites = sites;
        if path == node.file_path && !file_occurrences.iter().any(|o| o.site == "definition") {
            // Renaming the uses without the definition would break every one.
            let definition = locate_definition(&sources, &source, node, new_name)?;
            file_occurrences.push(definition);
            sites.remove(&node.line_start.unwrap_or(0));
        }
        let skip = kept.get(&path).cloned().unwrap_or_default();
        for occ in lexical_sites(&sources, &source, &sites, &name, new_name, mode) {
            if !skip.contains(&(occ.line, occ.col)) {
                file_occurrences.push(occ);
            }
        }
    }

    if !unreadable.contains_key(&node.file_path)
        && !occurrences
            .get(&node.file_path)
            .is_some_and(|found| found.iter().any(|o| o.site == "definition"))
    {
        // Renaming the uses without the definition would break every one.
        return None;
    }

    let mut edits: Vec<RenameEdit> = Vec::new();
    for (path, file_occurrences) in occurrences {
        let mut placed: HashSet<(i64, i64)> = HashSet::new();
        let mut sorted = file_occurrences;
        sorted.sort_by_key(|o| (o.line, o.col));
        for occ in sorted {
            if !placed.insert((occ.line, occ.col)) {
                continue;
            }
            edits.push(RenameEdit {
                file: path.clone(),
                line: occ.line,
                column: Some(occ.col + 1),
                old: name.clone(),
                new: occ
                    .replacement
                    .clone()
                    .unwrap_or_else(|| new_name.to_string()),
                site: occ.site,
                confidence: "high".to_string(),
            });
        }
    }
    // Files that could not be read keep the graph's line; applying such an
    // edit takes the first whole-word match on that line.
    for (path, sites) in unreadable {
        let mut sorted: Vec<(i64, &String)> = sites.iter().map(|(l, s)| (*l, s)).collect();
        sorted.sort_by_key(|(l, _)| *l);
        for (line, kind) in sorted {
            edits.push(RenameEdit {
                file: path.clone(),
                line,
                column: None,
                old: name.clone(),
                new: new_name.to_string(),
                site: kind.clone(),
                confidence: "high".to_string(),
            });
        }
    }
    edits.sort_by(|a, b| {
        (&a.file, a.line, a.column.unwrap_or(0)).cmp(&(&b.file, b.line, b.column.unwrap_or(0)))
    });
    Some(edits)
}

/// Build a rename edit list for `old_name` -> `new_name`.
///
/// `old_name` is a symbol name, a dotted symbol (`Widget.render`) or a
/// qualified name (`pkg/util.py::helper`). Every edit names one exact place:
/// a line and a 1-based `column` where the old name starts as a code token,
/// plus the `site` it is (`definition`, `call`, `reference`, `import`,
/// `export`, `attribute` or `__all__`). Import statements are covered:
/// `from module import name`, its multi-line and aliased forms, relative
/// imports, package re-exports with their `__all__` entries,
/// `import module` with `module.name`, and the JS/TS `import { name }`
/// family. An alias keeps its own name, and a comment, a string or an
/// unrelated name that contains the old one is never an edit. An edit carries
/// no `column` only when its file could not be read; applying it then takes
/// the first whole-word match.
///
/// The preview is persisted to `.code-review-graph/refactors.db` with every
/// edit so a later `apply_refactor` (or a new process) can consume it.
pub fn rename_preview(
    conn: &Connection,
    root: &Path,
    old_name: &str,
    new_name: &str,
) -> anyhow::Result<RenamePreview> {
    let node = rename_target(conn, root, old_name)
        .ok_or_else(|| anyhow::anyhow!("rename_preview: node {:?} not found", old_name))?;

    let edits = rename_edits(conn, &node, new_name).ok_or_else(|| {
        anyhow::anyhow!(
            "rename_preview: {} is not at {}:{} any more; the graph is stale",
            node.name,
            node.file_path,
            node.line_start.unwrap_or(0)
        )
    })?;

    let mut counts: HashMap<&str, i64> = HashMap::new();
    for edit in &edits {
        *counts.entry(edit.confidence.as_str()).or_insert(0) += 1;
    }
    let stats = serde_json::json!({
        "high": counts.get("high").copied().unwrap_or(0),
        "medium": counts.get("medium").copied().unwrap_or(0),
        "low": counts.get("low").copied().unwrap_or(0),
    });

    let created_at = now_seconds();
    // Expired previews are cleaned up on every rename, as `_cleanup_expired`
    // does in the CRG.
    let pending_conn = pending::open_pending(root)
        .map_err(|e| anyhow::anyhow!("rename_preview: could not open pending previews: {e}"))?;
    pending::cleanup_expired(&pending_conn, created_at, pending::TTL_SECONDS)
        .map_err(|e| anyhow::anyhow!("rename_preview: cleanup failed: {e}"))?;
    let refactor_id = pending::new_pending_id(&pending_conn)
        .map_err(|e| anyhow::anyhow!("rename_preview: could not allocate a refactor_id: {e}"))?;

    let preview = RenamePreview {
        refactor_id: refactor_id.clone(),
        kind: "rename".to_string(),
        old_name: sanitize_name(old_name),
        new_name: sanitize_name(new_name),
        qualified_name: sanitize_name(&node.qualified_name),
        edits,
        stats,
        created_at,
    };

    let serialized = serde_json::to_value(&preview.edits)
        .map_err(|e| anyhow::anyhow!("rename_preview: could not serialize edits: {e}"))?;
    pending::save_pending(
        &pending_conn,
        &PendingRefactor {
            id: refactor_id,
            created_at,
            repo_root: root.to_string_lossy().replace('\\', "/"),
            old_name: preview.old_name.clone(),
            new_name: preview.new_name.clone(),
            edits: serialized.to_string(),
        },
    )
    .map_err(|e| anyhow::anyhow!("rename_preview: could not save the preview: {e}"))?;

    tracing::info!(
        "rename_preview: created refactor {} ({} -> {}, {} edits)",
        preview.refactor_id,
        old_name,
        new_name,
        preview.edits.len()
    );
    Ok(preview)
}
