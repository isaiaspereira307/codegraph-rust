// ABOUTME: Detects unreferenced Function/Class nodes, mirroring code-review-graph find_dead_code.
// ABOUTME: Reads SQLite with the same queries and exclusion order as CRG v2.4.0.

use codegraph_core::test_detection::is_test_file_with_helper_dirs;
use regex::Regex;
use rusqlite::{Connection, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use crate::analysis::flows::entry::{
    has_framework_decorator_in, has_override_decorator, matches_entry_name_for,
};
use crate::analysis::sanitize_name;

const CLAIMED_ENDPOINT_KEY: &str = "claimed_endpoint";
const INHERITED_ENDPOINT_KEY: &str = "inherited_endpoint";
const INHERITED_THROUGH_KEY: &str = "inherited_through";

static FRAMEWORK_BASE_CLASSES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "Base",
        "DeclarativeBase",
        "Model",
        "BaseModel",
        "BaseSettings",
        "db.Model",
        "TableBase",
        "Stack",
        "NestedStack",
        "Construct",
        "Resource",
    ])
});

const CDK_CLASS_SUFFIXES: &[&str] = &["Stack", "Construct", "Pipeline", "Resources", "Layer"];

static MOCK_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(mock[A-Z_]|Mock[A-Z]|createMock[A-Z])|(Mock|Stub|Fake|Spy)$").unwrap()
});

static TYPE_IDENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Z][A-Za-z0-9_]*").unwrap());

static STORYBOOK_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.stories\.[jt]sx?$").unwrap());

static JS_FAMILY: LazyLock<HashSet<String>> = LazyLock::new(|| {
    ["javascript", "typescript", "tsx"]
        .into_iter()
        .map(str::to_string)
        .collect()
});

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeadSymbol {
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub file: String,
    pub file_path: String,
    pub relative_path: String,
    pub line: Option<i64>,
    pub language: Option<String>,
}

#[derive(Clone)]
struct NodeRow {
    kind: String,
    name: String,
    qualified_name: String,
    file_path: String,
    line_start: Option<i64>,
    language: Option<String>,
    parent_name: Option<String>,
    #[allow(dead_code)]
    params: Option<String>,
    #[allow(dead_code)]
    return_type: Option<String>,
    is_test: bool,
    extra: serde_json::Value,
}

fn load_json_extra(raw: Option<String>) -> serde_json::Value {
    match raw.as_deref() {
        Some(s) => serde_json::from_str(s).unwrap_or_else(|_| serde_json::json!({})),
        None => serde_json::json!({}),
    }
}

fn decorators_from_extra(extra: &serde_json::Value) -> Vec<String> {
    match extra.get("decorators") {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn extra_bool(extra: &serde_json::Value, key: &str) -> bool {
    match extra.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    }
}

fn extra_str<'a>(extra: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    extra.get(key).and_then(|v| v.as_str())
}

fn ascii_fold(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.chars()
            .map(|c| {
                if c.is_ascii_uppercase() {
                    (c as u8 + 32) as char
                } else {
                    c
                }
            })
            .collect()
    }
}

fn normalize_path(p: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn repo_relative(file_path: &str, root: &Path) -> Option<String> {
    let p = Path::new(file_path);
    if !p.is_absolute() {
        return Some(file_path.replace('\\', "/"));
    }
    let root_can = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let p_can = p.canonicalize().unwrap_or_else(|_| normalize_path(p));
    let root_can = normalize_path(&root_can);
    let p_can = normalize_path(&p_can);
    p_can
        .strip_prefix(&root_can)
        .ok()
        .map(|r| r.to_string_lossy().replace('\\', "/"))
}

fn path_segments(file_path: &str, root: &Path) -> Vec<String> {
    let rel = repo_relative(file_path, root).unwrap_or_else(|| file_path.to_string());
    let normalized = rel.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts.len() <= 1 {
        return Vec::new();
    }
    parts[..parts.len() - 1]
        .iter()
        .filter(|p| {
            p.len() >= 4
                && !matches!(
                    p.to_ascii_lowercase().as_str(),
                    "home" | "src" | "lib" | "app"
                )
        })
        .map(|p| p.to_string())
        .collect()
}

fn in_test_file(file_path: &str, root: &Path) -> bool {
    let rel = repo_relative(file_path, root);
    let check = rel.as_deref().unwrap_or(file_path);
    is_test_file_with_helper_dirs(check)
}

fn compatible_edge_languages(language: &str) -> Option<HashSet<String>> {
    if language.is_empty() {
        return None;
    }
    let normalized = language.to_ascii_lowercase();
    if JS_FAMILY.contains(&normalized) {
        return Some(JS_FAMILY.clone());
    }
    Some(HashSet::from([language.to_string()]))
}

fn collect_type_referenced_names(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt =
        conn.prepare("SELECT params, return_type FROM nodes WHERE kind IN ('Function', 'Test')")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
        ))
    })?;
    let mut names = HashSet::new();
    for row in rows {
        let (params, ret) = row?;
        for text in [params.as_deref(), ret.as_deref()].into_iter().flatten() {
            for m in TYPE_IDENT_RE.find_iter(text) {
                names.insert(m.as_str().to_string());
            }
        }
    }
    Ok(names)
}

fn load_candidates(
    conn: &Connection,
    kind: Option<&str>,
    file_pattern: Option<&str>,
) -> Result<Vec<NodeRow>> {
    let kinds: Vec<&str> = match kind {
        Some(k) => vec![k],
        None => vec!["Function", "Class"],
    };
    let placeholders = kinds.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let mut sql = format!(
        "SELECT kind, name, qualified_name, file_path, line_start, language, parent_name, \
         params, return_type, is_test, extra FROM nodes WHERE kind IN ({placeholders})"
    );
    let mut params: Vec<rusqlite::types::Value> = kinds
        .iter()
        .map(|k| rusqlite::types::Value::from(k.to_string()))
        .collect();
    if let Some(pat) = file_pattern {
        sql.push_str(" AND file_path LIKE ?");
        params.push(format!("%{pat}%").into());
    }
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
        let extra_raw: Option<String> = r.get(10)?;
        Ok(NodeRow {
            kind: r.get(0)?,
            name: r.get(1)?,
            qualified_name: r.get(2)?,
            file_path: r.get(3)?,
            line_start: r.get(4)?,
            language: r.get(5)?,
            parent_name: r.get(6)?,
            params: r.get(7)?,
            return_type: r.get(8)?,
            is_test: r.get::<_, Option<i64>>(9)?.unwrap_or(0) != 0,
            extra: load_json_extra(extra_raw),
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

struct EdgeEvidence {
    incoming_kinds: HashMap<String, HashSet<String>>,
    bare_files_by_language: HashMap<(String, String, Option<String>), HashSet<String>>,
    bare_files_all: HashMap<(String, String), HashSet<String>>,
    suffix_call_files: HashMap<String, HashSet<String>>,
    tested_files: HashMap<String, HashSet<String>>,
    member_call_names: HashSet<String>,
    class_bases: HashMap<String, Vec<String>>,
    base_targets: HashMap<String, HashSet<String>>,
    importer_files: HashMap<String, HashSet<String>>,
}

fn load_edge_evidence(conn: &Connection, candidates: &[NodeRow]) -> Result<EdgeEvidence> {
    let mut incoming_kinds: HashMap<String, HashSet<String>> = HashMap::new();
    let mut bare_files_by_language: HashMap<(String, String, Option<String>), HashSet<String>> =
        HashMap::new();
    let mut bare_files_all: HashMap<(String, String), HashSet<String>> = HashMap::new();
    let mut suffix_call_files: HashMap<String, HashSet<String>> = HashMap::new();
    let mut tested_files: HashMap<String, HashSet<String>> = HashMap::new();
    let mut member_call_names: HashSet<String> = HashSet::new();
    let mut class_bases: HashMap<String, Vec<String>> = HashMap::new();
    let mut base_targets: HashMap<String, HashSet<String>> = HashMap::new();
    let mut importer_files: HashMap<String, HashSet<String>> = HashMap::new();

    let class_names: HashSet<String> = candidates
        .iter()
        .filter(|n| n.kind == "Class")
        .map(|n| ascii_fold(&n.name))
        .collect();
    let max_class_name_length = class_names
        .iter()
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(0);

    let sql = format!(
        "SELECT e.kind, e.source_qualified, e.target_qualified, e.file_path, n.language, \
         CASE WHEN instr(e.extra, '\"{CLAIMED_ENDPOINT_KEY}\"') AND json_valid(e.extra) \
         THEN json_extract(e.extra, '$.{CLAIMED_ENDPOINT_KEY}') \
         WHEN instr(e.extra, '\"{INHERITED_ENDPOINT_KEY}\"') AND json_valid(e.extra) \
         THEN json_extract(e.extra, '$.{INHERITED_ENDPOINT_KEY}') END, \
         CASE WHEN instr(e.extra, '\"{INHERITED_THROUGH_KEY}\"') AND json_valid(e.extra) \
         THEN json_extract(e.extra, '$.{INHERITED_THROUGH_KEY}') END \
         FROM edges e LEFT JOIN nodes n ON n.qualified_name = e.source_qualified \
         WHERE e.kind IN ('CALLS', 'TESTED_BY', 'IMPORTS_FROM', 'INHERITS', 'REFERENCES')"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    for row in rows {
        let (edge_kind, source, target, file_path, language, claimed, through) = row?;
        if edge_kind == "INHERITS" {
            let base = target.rsplit("::").next().unwrap_or(&target).to_string();
            class_bases.entry(source.clone()).or_default().push(base);
            base_targets
                .entry(source.clone())
                .or_default()
                .insert(target.clone());
        } else if edge_kind == "IMPORTS_FROM" {
            importer_files
                .entry(file_path.clone())
                .or_default()
                .insert(target.clone());
        }
        if STORYBOOK_FILE_RE.is_match(&file_path) {
            continue;
        }
        incoming_kinds
            .entry(target.clone())
            .or_default()
            .insert(edge_kind.clone());
        if edge_kind == "CALLS" || edge_kind == "INHERITS" {
            bare_files_by_language
                .entry((edge_kind.clone(), target.clone(), language.clone()))
                .or_default()
                .insert(file_path.clone());
            bare_files_all
                .entry((edge_kind.clone(), target.clone()))
                .or_default()
                .insert(file_path.clone());
        }
        if edge_kind == "CALLS" {
            let mut named = HashSet::from([target.clone()]);
            if let Some(c) = claimed.as_deref() {
                named.insert(c.to_string());
            }
            if let Some(t) = through.as_deref() {
                let leaf = target.rsplit('.').next().unwrap_or(&target);
                named.insert(format!("{t}.{leaf}"));
            }
            for written_target in named {
                if written_target.contains("::") {
                    let leaf = written_target
                        .rsplit("::")
                        .next()
                        .unwrap_or(&written_target);
                    suffix_call_files
                        .entry(ascii_fold(leaf))
                        .or_default()
                        .insert(file_path.clone());
                }
                let lowered_target = ascii_fold(&written_target);
                let chars: Vec<(usize, char)> = lowered_target.char_indices().collect();
                for (i, (byte_end, ch)) in chars.iter().enumerate() {
                    if *ch != '.' {
                        continue;
                    }
                    let end_char = i;
                    let start_min = end_char.saturating_sub(max_class_name_length);
                    for start_char in start_min..end_char {
                        let start_byte = chars[start_char].0;
                        let candidate = &lowered_target[start_byte..*byte_end];
                        if class_names.contains(candidate) {
                            member_call_names.insert(candidate.to_string());
                        }
                    }
                }
            }
        } else if edge_kind == "TESTED_BY" {
            tested_files
                .entry(source.clone())
                .or_default()
                .insert(file_path.clone());
        }
    }

    Ok(EdgeEvidence {
        incoming_kinds,
        bare_files_by_language,
        bare_files_all,
        suffix_call_files,
        tested_files,
        member_call_names,
        class_bases,
        base_targets,
        importer_files,
    })
}

fn name_counts(conn: &Connection) -> Result<HashMap<String, i64>> {
    let mut stmt = conn.prepare(
        "SELECT name, COUNT(*) FROM nodes \
         WHERE kind IN ('Function', 'Class') AND is_test = 0 \
         GROUP BY name",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (n, c) = row?;
        out.insert(n, c);
    }
    Ok(out)
}

fn csharp_member_scopes(conn: &Connection) -> Result<HashMap<String, HashSet<String>>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT parent_name FROM nodes WHERE language = 'csharp' \
         AND parent_name IS NOT NULL AND kind IN ('Function', 'Test')",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut scopes: HashMap<String, HashSet<String>> = HashMap::new();
    for row in rows {
        let parent = row?;
        let leaf = parent.rsplit('.').next().unwrap_or(&parent).to_string();
        scopes.entry(leaf).or_default().insert(parent);
    }
    Ok(scopes)
}

fn bare_files(ev: &EdgeEvidence, name: &str, language: &str, edge_kind: &str) -> HashSet<String> {
    match compatible_edge_languages(language) {
        None => ev
            .bare_files_all
            .get(&(edge_kind.to_string(), name.to_string()))
            .cloned()
            .unwrap_or_default(),
        Some(langs) => {
            let mut out = HashSet::new();
            for lang in langs {
                if let Some(files) = ev.bare_files_by_language.get(&(
                    edge_kind.to_string(),
                    name.to_string(),
                    Some(lang),
                )) {
                    out.extend(files.iter().cloned());
                }
            }
            out
        }
    }
}

fn is_plausible_caller(
    edge_file: &str,
    node_file: &str,
    node_name: &str,
    ev: &EdgeEvidence,
    name_counts: &HashMap<String, i64>,
    root: &Path,
) -> bool {
    if edge_file == node_file {
        return true;
    }
    if !node_name.is_empty() && name_counts.get(node_name).copied().unwrap_or(0) == 1 {
        return true;
    }
    let Some(imp_targets) = ev.importer_files.get(edge_file) else {
        return false;
    };
    for imp_target in imp_targets {
        let imp_path = if imp_target.contains("::") {
            imp_target.split("::").next().unwrap_or(imp_target)
        } else {
            imp_target.as_str()
        };
        if imp_path.ends_with("/__init__.py") {
            let imp_dir = &imp_path[..imp_path.len() - "/__init__.py".len()];
            if node_file.starts_with(&format!("{imp_dir}/")) {
                return true;
            }
        }
        if imp_path.starts_with(node_file) || node_file.starts_with(&format!("{imp_path}/")) {
            return true;
        }
        if let Some(imp2_targets) = ev.importer_files.get(imp_target) {
            for imp2 in imp2_targets {
                let imp2_path = if imp2.contains("::") {
                    imp2.split("::").next().unwrap_or(imp2)
                } else {
                    imp2.as_str()
                };
                if imp2_path.ends_with("/__init__.py") {
                    let imp2_dir = &imp2_path[..imp2_path.len() - "/__init__.py".len()];
                    if node_file.starts_with(&format!("{imp2_dir}/")) {
                        return true;
                    }
                }
                if imp2_path.starts_with(node_file)
                    || node_file.starts_with(&format!("{imp2_path}/"))
                {
                    return true;
                }
            }
        }
        if !imp_target.starts_with('/') {
            for seg in path_segments(node_file, root) {
                if imp_target.contains(&seg) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_entry_point(node: &NodeRow) -> bool {
    let decorators = decorators_from_extra(&node.extra);
    if has_framework_decorator_in(&decorators) || has_override_decorator(&decorators) {
        return true;
    }
    matches_entry_name_for(&node.name, node.language.as_deref())
}

pub fn find_dead_code(
    conn: &Connection,
    root: &Path,
    kind: Option<&str>,
    file_pattern: Option<&str>,
) -> Result<Vec<DeadSymbol>> {
    let candidates = load_candidates(conn, kind, file_pattern)?;
    let type_ref_names = collect_type_referenced_names(conn)?;
    let ev = load_edge_evidence(conn, &candidates)?;
    let name_counts = name_counts(conn)?;
    let mut csharp_scopes: Option<HashMap<String, HashSet<String>>> = None;

    let mut dead = Vec::new();
    for node in &candidates {
        if node.is_test || in_test_file(&node.file_path, root) {
            continue;
        }
        if node.file_path.ends_with(".d.ts") {
            continue;
        }
        if node.name.starts_with("__") && node.name.ends_with("__") {
            continue;
        }
        if node.name == "constructor" && node.parent_name.is_some() {
            continue;
        }
        if node.is_test || in_test_file(&node.file_path, root) {
            if MOCK_NAME_RE.is_match(&node.name) {
                continue;
            }
        }
        if extra_str(&node.extra, "verilog_kind").is_some() {
            continue;
        }
        let xslt_kind = extra_str(&node.extra, "xslt_kind");
        if (xslt_kind == Some("match_template") || xslt_kind == Some("named_template"))
            && extra_str(&node.extra, "match").is_some()
        {
            continue;
        }
        if extra_bool(&node.extra, "abstract") {
            continue;
        }
        if is_entry_point(node) {
            continue;
        }
        if node.kind == "Class" && type_ref_names.contains(&node.name) {
            continue;
        }
        let decorators = decorators_from_extra(&node.extra);
        if node.kind == "Class" && has_framework_decorator_in(&decorators) {
            continue;
        }

        let is_framework_class = false;
        let check_qn: Option<&str> = if node.kind == "Class" {
            Some(&node.qualified_name)
        } else if node.parent_name.is_some() {
            node.qualified_name.rsplit_once('.').map(|(p, _)| p)
        } else {
            None
        };
        let mut is_framework_class = is_framework_class;
        if let Some(check_qn) = check_qn {
            let base_names: HashSet<String> = ev
                .base_targets
                .get(check_qn)
                .into_iter()
                .flatten()
                .map(|t| t.rsplit("::").next().unwrap_or(t).to_string())
                .collect();
            if base_names
                .iter()
                .any(|b| FRAMEWORK_BASE_CLASSES.contains(b.as_str()))
            {
                is_framework_class = true;
            }
        }
        if node.kind == "Class" {
            if is_framework_class {
                continue;
            }
            if CDK_CLASS_SUFFIXES.iter().any(|s| node.name.ends_with(s)) {
                continue;
            }
        }
        if node.kind == "Function" && is_framework_class {
            continue;
        }
        if node.kind == "Function" {
            if let Some(parent) = node.parent_name.as_deref() {
                if CDK_CLASS_SUFFIXES.iter().any(|s| parent.ends_with(s)) {
                    continue;
                }
            }
        }
        if !decorators.is_empty() {
            if node.kind == "Function" || node.kind == "Test" {
                if decorators.iter().any(|d| {
                    matches!(
                        d.as_str(),
                        "property" | "abstractmethod" | "classmethod" | "staticmethod"
                    ) || d.ends_with(".abstractmethod")
                        || d.starts_with("HostListener")
                }) {
                    continue;
                }
            }
            if node.kind == "Class" && decorators.iter().any(|d| d.contains("dataclass")) {
                continue;
            }
        }
        if node.kind == "Function" && node.parent_name.is_some() {
            let parent_qn = node
                .qualified_name
                .rsplit_once('.')
                .map(|(p, _)| p)
                .unwrap_or("");
            let base_class_names: Vec<String> = ev
                .base_targets
                .get(parent_qn)
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            let mut overridden = false;
            for base_name in &base_class_names {
                let base_method_qn = format!("{base_name}.{}", node.name);
                let mut base_nodes = conn
                    .prepare("SELECT extra FROM nodes WHERE qualified_name = ?1 LIMIT 1")?
                    .query_map([base_method_qn.as_str()], |r| r.get::<_, Option<String>>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if base_nodes.is_empty() {
                    let base_method_qn2 =
                        format!("{}::{}.{}", node.file_path, base_name, node.name);
                    base_nodes = conn
                        .prepare("SELECT extra FROM nodes WHERE qualified_name = ?1 LIMIT 1")?
                        .query_map([base_method_qn2.as_str()], |r| {
                            r.get::<_, Option<String>>(0)
                        })?
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                }
                if let Some(extra_raw) = base_nodes.into_iter().next() {
                    let extra = load_json_extra(extra_raw);
                    let base_decos = decorators_from_extra(&extra);
                    if base_decos.iter().any(|d| d.contains("abstractmethod")) {
                        overridden = true;
                        break;
                    }
                }
            }
            if overridden {
                continue;
            }
        }

        let mut incoming: HashSet<String> = ev
            .incoming_kinds
            .get(&node.qualified_name)
            .cloned()
            .unwrap_or_default();
        if !incoming.contains("CALLS") {
            if let Some(parent) = node.parent_name.as_deref() {
                let class_qn = format!("{parent}::{}", node.name);
                if let Some(kinds) = ev.incoming_kinds.get(&class_qn) {
                    incoming.extend(kinds.iter().cloned());
                }
            }
        }
        if !incoming.contains("CALLS") {
            let lang = node.language.as_deref().unwrap_or("");
            let bare = bare_files(&ev, &node.name, lang, "CALLS");
            let suffix = ev
                .suffix_call_files
                .get(&ascii_fold(&node.name))
                .cloned()
                .unwrap_or_default();
            let plausible = bare.iter().chain(suffix.iter()).any(|f| {
                is_plausible_caller(f, &node.file_path, &node.name, &ev, &name_counts, root)
            });
            if plausible {
                incoming.insert("CALLS".to_string());
            }
        }

        let mut outgoing_tb = ev
            .tested_files
            .get(&node.qualified_name)
            .is_some_and(|s| !s.is_empty());
        if !outgoing_tb {
            if let Some(parent) = node.parent_name.as_deref() {
                let class_qn = format!("{parent}::{}", node.name);
                outgoing_tb = ev
                    .tested_files
                    .get(&class_qn)
                    .is_some_and(|s| !s.is_empty());
            }
        }
        if !outgoing_tb {
            if let Some(files) = ev.tested_files.get(&node.name) {
                outgoing_tb = files.iter().any(|f| {
                    is_plausible_caller(f, &node.file_path, &node.name, &ev, &name_counts, root)
                });
            }
        }

        if node.kind == "Class" && !incoming.contains("INHERITS") {
            let lang = node.language.as_deref().unwrap_or("");
            let has = ev
                .incoming_kinds
                .get(&node.name)
                .is_some_and(|k| k.contains("INHERITS"))
                && !bare_files(&ev, &node.name, lang, "INHERITS").is_empty();
            if has {
                incoming.insert("INHERITS".to_string());
            }
        }

        let has_callers = incoming.contains("CALLS");
        let has_test_refs = outgoing_tb;
        let has_importers = incoming.contains("IMPORTS_FROM");
        let has_references = incoming.contains("REFERENCES");
        let has_subclasses = incoming.contains("INHERITS");
        let mut has_callers = has_callers;

        let no_refs =
            !(has_callers || has_test_refs || has_importers || has_references || has_subclasses);
        if node.kind == "Class" && no_refs {
            if ev.member_call_names.contains(&ascii_fold(&node.name)) {
                has_callers = true;
            }
        }

        if !(has_callers || has_test_refs || has_importers || has_references || has_subclasses) {
            let mut polymorphic = false;
            if node.kind == "Function" && node.parent_name.is_some() && !has_callers {
                let method_suffix = format!(".{}", node.name);
                if node.qualified_name.ends_with(&method_suffix) {
                    let class_qn =
                        &node.qualified_name[..node.qualified_name.len() - method_suffix.len()];
                    if let Some(base_class_names) = ev.class_bases.get(class_qn) {
                        'outer: for base_name in base_class_names {
                            let mut base_parents = vec![base_name.clone()];
                            if node.language.as_deref() == Some("csharp") {
                                let scopes = match csharp_scopes.as_ref() {
                                    Some(s) => s,
                                    None => {
                                        csharp_scopes = Some(csharp_member_scopes(conn)?);
                                        csharp_scopes.as_ref().unwrap()
                                    }
                                };
                                let leaf = base_name.rsplit('.').next().unwrap_or(base_name);
                                if let Some(cands) = scopes.get(leaf) {
                                    for scope in cands {
                                        if scope != base_name
                                            && scope.ends_with(&format!(".{base_name}"))
                                        {
                                            base_parents.push(scope.clone());
                                        }
                                    }
                                }
                            }
                            for parent in &base_parents {
                                let mut stmt = conn.prepare(
                                    "SELECT n.qualified_name FROM nodes n \
                                     WHERE n.parent_name = ?1 AND n.name = ?2 \
                                     AND n.kind IN ('Function', 'Test')",
                                )?;
                                let rows = stmt
                                    .query_map(rusqlite::params![parent, node.name], |r| {
                                        r.get::<_, String>(0)
                                    })?;
                                for row in rows {
                                    let base_method_qn = row?;
                                    if ev
                                        .incoming_kinds
                                        .get(&base_method_qn)
                                        .is_some_and(|k| k.contains("CALLS"))
                                    {
                                        polymorphic = true;
                                        break 'outer;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !polymorphic && !has_callers {
                let rel =
                    repo_relative(&node.file_path, root).unwrap_or_else(|| node.file_path.clone());
                dead.push(DeadSymbol {
                    name: sanitize_name(&node.name),
                    qualified_name: sanitize_name(&node.qualified_name),
                    kind: node.kind.clone(),
                    file: node.file_path.clone(),
                    file_path: node.file_path.clone(),
                    relative_path: rel,
                    line: node.line_start,
                    language: node.language.clone(),
                });
            }
        }
    }

    Ok(dead)
}
