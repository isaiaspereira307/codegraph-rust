// ABOUTME: Tests for the rename preview, ported from code-review-graph refactor tests.
// ABOUTME: Hand-built SQLite fixtures mirror CRG node/edge shapes; sources are real files.

use codegraph_graph::refactor::{RenamePreview, load_pending, open_pending, rename_preview};
use rusqlite::Connection;
use std::path::PathBuf;
use tempfile::TempDir;

struct Repo {
    _dir: TempDir,
    conn: Connection,
    root: PathBuf,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let conn = Connection::open(dir.path().join("graph.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE nodes (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                qualified_name TEXT NOT NULL UNIQUE,
                file_path TEXT NOT NULL,
                line_start INTEGER,
                line_end INTEGER,
                is_test INTEGER DEFAULT 0,
                language TEXT,
                parent_name TEXT,
                params TEXT,
                return_type TEXT,
                extra TEXT DEFAULT '{}',
                symbol TEXT,
                community_id INTEGER,
                updated_at INTEGER DEFAULT 0
            );
            CREATE TABLE edges (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL,
                source_qualified TEXT NOT NULL,
                target_qualified TEXT NOT NULL,
                file_path TEXT NOT NULL DEFAULT '',
                line INTEGER DEFAULT 0,
                extra TEXT DEFAULT '{}',
                updated_at INTEGER DEFAULT 0
            );",
        )
        .unwrap();
        Repo {
            _dir: dir,
            conn,
            root,
        }
    }

    /// Writes a source file under the repo root and returns its absolute path.
    fn write(&self, rel: &str, content: &str) -> String {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().replace('\\', "/")
    }

    fn file_node(&self, file: &str) {
        self.conn
            .execute(
                "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
                 language, symbol) VALUES ('File', ?1, ?1, ?1, 1, 100, NULL, ?1)",
                rusqlite::params![file],
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn symbol(
        &self,
        kind: &str,
        name: &str,
        file: &str,
        line_start: i64,
        line_end: i64,
        language: &str,
        parent: Option<&str>,
    ) {
        let qualified = match parent {
            Some(p) => format!("{file}::{p}.{name}"),
            None => format!("{file}::{name}"),
        };
        let symbol = qualified.split("::").nth(1).unwrap_or(&qualified);
        self.conn
            .execute(
                "INSERT INTO nodes (kind, name, qualified_name, file_path, line_start, line_end, \
                 language, parent_name, symbol) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    kind, name, qualified, file, line_start, line_end, language, parent, symbol
                ],
            )
            .unwrap();
    }

    fn edge(&self, kind: &str, source: &str, target: &str, file: &str, line: i64) {
        self.conn
            .execute(
                "INSERT INTO edges (kind, source_qualified, target_qualified, file_path, line) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![kind, source, target, file, line],
            )
            .unwrap();
    }

    /// The module-file IMPORTS_FROM edge the CRG parser writes for an import.
    fn imports_module(&self, from_file: &str, module_file: &str, line: i64) {
        self.edge("IMPORTS_FROM", from_file, module_file, from_file, line);
    }

    /// The symbol-level IMPORTS_FROM edge (`from module import name`).
    fn imports_symbol(&self, from_file: &str, symbol: &str, line: i64) {
        self.edge("IMPORTS_FROM", from_file, symbol, from_file, line);
    }

    fn preview(&self, old: &str, new: &str) -> anyhow::Result<RenamePreview> {
        rename_preview(&self.conn, &self.root, old, new)
    }
}

/// 1-based character column of `needle` in `line`.
fn col_of(line: &str, needle: &str) -> i64 {
    line.find(needle)
        .map(|byte| line[..byte].chars().count() as i64 + 1)
        .unwrap_or(-1)
}

fn edits_in<'a>(preview: &'a RenamePreview, suffix: &str) -> Vec<(i64, i64, &'a str)> {
    let mut out: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with(suffix))
        .map(|e| (e.line, e.column.unwrap_or(0), e.site.as_str()))
        .collect();
    out.sort();
    out
}

const UTIL_FULL: &str = "\
def helper(x):
    return x * 2


def a():
    return 'a'


def b():
    return 'b'


class Widget:
    def render(self):
        return 'w'
";

/// util.py (helper at line 1) plus main.py that imports and calls it, with
/// the module-file and symbol-level IMPORTS_FROM edges and a bare CALLS edge.
fn seed_util_main(repo: &Repo, util: &str, main: &str) {
    let util_path = repo.write("pkg/util.py", util);
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    // The caller function, so the bare CALLS edge joins a source node.
    repo.symbol("Function", "main", &main_path, 3, 4, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    repo.imports_symbol(&main_path, &format!("{util_path}::helper"), 1);
    let call_line = main
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("helper("))
        .map(|(i, _)| i as i64 + 1)
        .unwrap_or(main.lines().count() as i64);
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "helper",
        &main_path,
        call_line,
    );
}

// ---------------------------------------------------------------------------
// Basic behavior (ported from test_refactor.py TestRenamePreview)
// ---------------------------------------------------------------------------

#[test]
fn test_rename_preview_returns_edits_with_refactor_id() {
    let repo = Repo::new();
    seed_util_main(
        &repo,
        UTIL_FULL,
        "from pkg.util import helper\n\nVALUE = helper(1)\n",
    );
    let preview = repo.preview("helper", "new_helper").unwrap();
    assert_eq!(preview.refactor_id.len(), 8);
    assert!(preview.refactor_id.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(preview.kind, "rename");
    assert_eq!(preview.old_name, "helper");
    assert_eq!(preview.new_name, "new_helper");
    assert!(preview.qualified_name.ends_with("pkg/util.py::helper"));
    assert!(preview.edits.len() >= 3);
    assert!(preview.stats["high"].as_i64().unwrap() > 0);
}

#[test]
fn test_rename_finds_callers_via_edges_alone() {
    // Ported from `test_rename_finds_callers`: the CRG seed has no files on
    // disk, so every edit keeps the graph's line without a column.
    let repo = Repo::new();
    let util = repo
        .root
        .join("utils.py")
        .to_string_lossy()
        .replace('\\', "/")
        .to_string();
    let main = repo
        .root
        .join("main.py")
        .to_string_lossy()
        .replace('\\', "/")
        .to_string();
    repo.file_node(&util);
    repo.file_node(&main);
    repo.symbol("Function", "helper", &util, 10, 20, "python", None);
    repo.symbol("Function", "run", &main, 5, 15, "python", None);
    repo.edge(
        "CALLS",
        &format!("{main}::run"),
        &format!("{util}::helper"),
        &main,
        10,
    );
    repo.imports_symbol(&main, &format!("{util}::helper"), 1);
    let preview = repo.preview("helper", "new_helper").unwrap();
    let files: std::collections::HashSet<&str> = preview
        .edits
        .iter()
        .map(|e| e.file.as_str())
        .map(|f| f.split('/').next_back().unwrap())
        .collect();
    assert!(files.contains("utils.py"));
    assert!(files.contains("main.py"));
    assert_eq!(preview.edits.len(), 3);
    assert!(preview.edits.iter().all(|e| e.column.is_none()));
    let sites: Vec<(&str, i64, &str)> = preview
        .edits
        .iter()
        .map(|e| {
            (
                e.file.split('/').next_back().unwrap(),
                e.line,
                e.site.as_str(),
            )
        })
        .collect();
    assert!(sites.contains(&("utils.py", 10, "definition")));
    assert!(sites.contains(&("main.py", 10, "call")));
    assert!(sites.contains(&("main.py", 1, "import")));
}

#[test]
fn test_rename_not_found() {
    let repo = Repo::new();
    seed_util_main(
        &repo,
        UTIL_FULL,
        "from pkg.util import helper\n\nVALUE = helper(1)\n",
    );
    assert!(repo.preview("nonexistent_function", "new_name").is_err());
}

#[test]
fn test_rename_never_falls_back_to_a_longer_name() {
    let repo = Repo::new();
    let util = repo.write("pkg/util.py", "def helper_count():\n    return 1\n");
    repo.file_node(&util);
    repo.symbol("Function", "helper_count", &util, 1, 2, "python", None);
    assert!(repo.preview("helper", "double").is_err());
    assert_eq!(
        std::fs::read_to_string(repo.root.join("pkg/util.py")).unwrap(),
        "def helper_count():\n    return 1\n"
    );
}

#[test]
fn test_rename_stores_in_pending() {
    let repo = Repo::new();
    seed_util_main(
        &repo,
        UTIL_FULL,
        "from pkg.util import helper\n\nVALUE = helper(1)\n",
    );
    let preview = repo.preview("helper", "new_helper").unwrap();
    let pending_conn = open_pending(&repo.root).unwrap();
    let stored = load_pending(&pending_conn, &preview.refactor_id)
        .unwrap()
        .expect("preview saved");
    assert_eq!(stored.old_name, "helper");
    assert_eq!(stored.new_name, "new_helper");
    let edits: serde_json::Value = serde_json::from_str(&stored.edits).unwrap();
    assert_eq!(
        edits.as_array().unwrap().len(),
        preview.edits.len(),
        "the pending preview keeps every edit"
    );
    assert_eq!(edits[0]["site"], preview.edits[0].site);
}

// ---------------------------------------------------------------------------
// Required plan cases
// ---------------------------------------------------------------------------

#[test]
fn simple_and_qualified_targets() {
    let repo = Repo::new();
    let main = "from pkg.util import helper\n\nVALUE = helper(1)\n";
    seed_util_main(&repo, UTIL_FULL, main);

    let bare = repo.preview("helper", "double").unwrap();
    let qualified = repo.preview("pkg/util.py::helper", "double").unwrap();
    assert_eq!(
        bare.edits
            .iter()
            .map(|e| (e.file.clone(), e.line, e.site.clone()))
            .collect::<Vec<_>>(),
        qualified
            .edits
            .iter()
            .map(|e| (e.file.clone(), e.line, e.site.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(bare.qualified_name, qualified.qualified_name);

    let main_text = "from pkg.util import helper";
    let import_line = bare.edits.iter().find(|e| e.site == "import").unwrap();
    assert_eq!(
        import_line.file,
        repo.root
            .join("pkg/main.py")
            .to_string_lossy()
            .replace('\\', "/")
    );
    assert_eq!(import_line.line, 1);
    assert_eq!(import_line.column, Some(col_of(main_text, "helper")));

    let def_line = bare.edits.iter().find(|e| e.site == "definition").unwrap();
    assert_eq!(def_line.line, 1);
    assert_eq!(def_line.column, Some(col_of("def helper(x):", "helper")));

    let call_line = bare.edits.iter().find(|e| e.site == "call").unwrap();
    assert_eq!(call_line.line, 3);
    assert_eq!(
        call_line.column,
        Some(col_of("VALUE = helper(1)", "helper"))
    );
}

#[test]
fn no_edit_inside_string_or_comment() {
    // Ported from `test_locals_comments_strings_and_longer_names`.
    let repo = Repo::new();
    let main = "\
from pkg.util import helper  # import helper


def main():
    helper_count = 2  # call helper here
    label = \"helper\"
    return helper(helper_count), label, f'{helper_count} helper'


def shadow(helper):
    return helper + 1


def local():
    helper = 40
    return helper + 2


class Holder:
    helper = 'class attribute'

    def get(self):
        return self.helper
";
    seed_util_main(&repo, UTIL_FULL, main);
    let preview = repo.preview("helper", "double").unwrap();
    assert_eq!(
        edits_in(&preview, "pkg/main.py"),
        vec![
            (1, col_of("from pkg.util import helper", "helper"), "import"),
            (
                7,
                col_of("    return helper(helper_count)", "helper"),
                "call"
            )
        ]
    );
}

#[test]
fn unicode_columns_are_character_based() {
    // Ported from `test_non_ascii_text_before_the_name_on_the_same_line`.
    let repo = Repo::new();
    let main = "\
# -*- coding: utf-8 -*-
from pkg.util import helper  # g\u{e9}n\u{e9}rateur \u{2615}


def main():
    \u{f1} = \"\u{65e5}\u{672c}\u{8a9e}\"; return helper(len(\u{f1})), \"na\u{ef}ve helper\"
";
    let util = format!("\u{feff}{UTIL_FULL}");
    let util_path = repo.write("pkg/util.py", &util);
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.symbol("Function", "main", &main_path, 5, 6, "python", None);
    repo.imports_module(&main_path, &util_path, 2);
    repo.imports_symbol(&main_path, &format!("{util_path}::helper"), 2);
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "helper",
        &main_path,
        6,
    );
    let preview = repo.preview("helper", "double").unwrap();
    let call = preview.edits.iter().find(|e| e.site == "call").unwrap();
    let line6 = main.lines().nth(5).unwrap();
    assert_eq!(call.line, 6);
    assert_eq!(call.column, Some(col_of(line6, "helper")));
    // The BOM is not a column.
    let def = preview
        .edits
        .iter()
        .find(|e| e.site == "definition")
        .unwrap();
    assert_eq!(def.column, Some(col_of("def helper(x):", "helper")));
}

#[test]
fn stats_high_medium_low() {
    // The CRG preview emits confidence "high" for every edit; medium and low
    // are always present and zero today.
    let repo = Repo::new();
    seed_util_main(
        &repo,
        UTIL_FULL,
        "from pkg.util import helper\n\nVALUE = helper(1)\n",
    );
    let preview = repo.preview("helper", "double").unwrap();
    let stats = &preview.stats;
    assert!(stats.get("high").is_some());
    assert!(stats.get("medium").is_some());
    assert!(stats.get("low").is_some());
    assert_eq!(stats["high"].as_i64().unwrap(), preview.edits.len() as i64);
    assert_eq!(stats["medium"].as_i64().unwrap(), 0);
    assert_eq!(stats["low"].as_i64().unwrap(), 0);
    assert!(preview.edits.iter().all(|e| e.confidence == "high"));
}

#[test]
fn preview_id_is_8_hex() {
    // Ported from `test_preview_twice_gives_the_same_edits`: the re-exporting
    // `__init__.py` makes a fourth edit.
    let repo = Repo::new();
    let init = repo.write("pkg/__init__.py", "from .util import helper\n");
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let main_path = repo.write(
        "pkg/main.py",
        "from pkg import helper\n\nVALUE = helper(1)\n",
    );
    for f in [&init, &util_path, &main_path] {
        repo.file_node(f);
    }
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.imports_module(&init, &util_path, 1);
    repo.imports_module(&main_path, &init, 1);
    let first = repo.preview("helper", "double").unwrap();
    let second = repo.preview("helper", "double").unwrap();
    assert_ne!(first.refactor_id, second.refactor_id);
    for preview in [&first, &second] {
        assert_eq!(preview.refactor_id.len(), 8);
        assert!(preview.refactor_id.chars().all(|c| c.is_ascii_hexdigit()));
    }
    // Same inputs, same edits.
    assert_eq!(first.edits, second.edits);
    assert_eq!(first.edits.len(), 4);
}

// ---------------------------------------------------------------------------
// Python import forms (ported from test_rename_imports.py)
// ---------------------------------------------------------------------------

#[test]
fn multiline_import_with_comments() {
    let repo = Repo::new();
    let main = "\
from pkg.util import (
    a,  # helper is below
    helper,  # the helper
    b,
)


def main():
    return a() + b() + str(helper(2))
";
    seed_util_main(&repo, UTIL_FULL, main);
    let preview = repo.preview("helper", "double").unwrap();
    let imports: Vec<(i64, i64)> = preview
        .edits
        .iter()
        .filter(|e| e.site == "import" && e.file.ends_with("pkg/main.py"))
        .map(|e| (e.line, e.column.unwrap()))
        .collect();
    assert_eq!(imports, vec![(3, 5)]);
    // The comment line and the string are never edits.
    assert!(
        !preview
            .edits
            .iter()
            .any(|e| e.file.ends_with("pkg/main.py") && e.line == 2)
    );
}

#[test]
fn alias_keeps_its_name_and_its_uses() {
    let repo = Repo::new();
    let main = "from pkg.util import helper as h\n\n\ndef main():\n    return h(5)\n";
    seed_util_main(&repo, UTIL_FULL, main);
    let preview = repo.preview("helper", "double").unwrap();
    let main_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/main.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        main_edits,
        vec![(
            1,
            col_of("from pkg.util import helper as h", "helper"),
            "import"
        )]
    );
}

#[test]
fn relative_imports_one_and_two_levels_up() {
    let repo = Repo::new();
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let near_path = repo.write(
        "pkg/near.py",
        "from .util import helper\n\nNEAR = helper(1)\n",
    );
    let far_path = repo.write(
        "pkg/sub/far.py",
        "from ..util import helper\n\nFAR = helper(2)\n",
    );
    repo.file_node(&util_path);
    repo.file_node(&near_path);
    repo.file_node(&far_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.imports_module(&near_path, &util_path, 1);
    repo.imports_module(&far_path, &util_path, 1);

    let preview = repo.preview("helper", "double").unwrap();
    let near_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/near.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        near_edits,
        vec![
            (1, col_of("from .util import helper", "helper"), "import"),
            (3, col_of("NEAR = helper(1)", "helper"), "call"),
        ]
    );
    let far_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/sub/far.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        far_edits,
        vec![
            (1, col_of("from ..util import helper", "helper"), "import"),
            (3, col_of("FAR = helper(2)", "helper"), "call"),
        ]
    );
}

#[test]
fn package_reexport_and_all() {
    let repo = Repo::new();
    let init = repo.write(
        "pkg/__init__.py",
        "from .util import Widget, helper\n\n__all__ = [\"Widget\", \"helper\"]\n",
    );
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let app_init = repo.write("app/__init__.py", "");
    let direct = repo.write(
        "app/direct.py",
        "from pkg import helper\n\nVALUE = helper(3)\n",
    );
    let star = repo.write("app/star.py", "from pkg import *\n\nVALUE = helper(4)\n");
    let attr = repo.write("app/attr.py", "import pkg\n\nVALUE = pkg.helper(5)\n");
    for f in [&init, &util_path, &app_init, &direct, &star, &attr] {
        repo.file_node(f);
    }
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.symbol("Class", "Widget", &util_path, 10, 13, "python", None);
    repo.imports_module(&init, &util_path, 1);
    repo.imports_symbol(&init, &format!("{util_path}::helper"), 1);
    repo.imports_module(&direct, &init, 1);
    repo.imports_module(&star, &init, 1);
    repo.imports_module(&attr, &init, 1);

    let preview = repo.preview("helper", "double").unwrap();
    // The re-exporting __init__ renames the import and its __all__ entry.
    let init_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/__init__.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        init_edits,
        vec![
            (
                1,
                col_of("from .util import Widget, helper", "helper"),
                "import"
            ),
            (
                3,
                col_of("__all__ = [\"Widget\", \"helper\"]", "helper"),
                "__all__"
            ),
        ]
    );
    // `from pkg import helper` and the star import are renamed; the
    // attribute access too.
    let direct_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("app/direct.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        direct_edits,
        vec![
            (1, col_of("from pkg import helper", "helper"), "import"),
            (3, col_of("VALUE = helper(3)", "helper"), "call"),
        ]
    );
    assert!(
        preview
            .edits
            .iter()
            .any(|e| e.file.ends_with("app/star.py") && e.line == 3)
    );
    let attr_edit = preview
        .edits
        .iter()
        .find(|e| e.file.ends_with("app/attr.py") && e.line == 3)
        .expect("pkg.helper renamed");
    assert_eq!(attr_edit.site, "attribute");
    assert_eq!(
        attr_edit.column,
        Some(col_of("VALUE = pkg.helper(5)", "helper"))
    );
}

#[test]
fn module_import_then_attribute() {
    let repo = Repo::new();
    let main = "\
import pkg.util
import pkg.util as pu
from pkg import util

REF = util.helper


def main():
    return pkg.util.helper(1) + pu.helper(2) + REF(3)
";
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    repo.imports_module(&main_path, &util_path, 2);
    repo.imports_module(&main_path, &util_path, 3);

    let preview = repo.preview("helper", "double").unwrap();
    let main_edits: Vec<(i64, i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/main.py"))
        .map(|e| (e.line, e.column.unwrap(), e.site.as_str()))
        .collect();
    assert_eq!(
        main_edits,
        vec![
            (5, col_of("REF = util.helper", "helper"), "attribute"),
            (
                9,
                col_of("    return pkg.util.helper(1)", "helper"),
                "attribute"
            ),
            (
                9,
                col_of(
                    "    return pkg.util.helper(1) + pu.helper(2) + REF(3)",
                    "pu.helper"
                ) + 3,
                "attribute"
            ),
        ]
    );
}

#[test]
fn method_rename_uses_attribute_mode() {
    // Ported from `test_rename_a_method_only_as_an_attribute` and the
    // chained/f-string case: the method is reached only as `w.render()`, and
    // a call the graph dates by its receiver's line is found where its name
    // is, never inside the comment.
    let repo = Repo::new();
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let main = "\
from pkg.util import Widget


def render():
    return 'module-level render'


def main():
    w = Widget()
    return w.render() + render()
";
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol(
        "Function",
        "render",
        &util_path,
        14,
        15,
        "python",
        Some("Widget"),
    );
    repo.symbol("Function", "render", &main_path, 4, 5, "python", None);
    repo.symbol("Function", "main", &main_path, 8, 10, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "render",
        &main_path,
        10,
    );

    let preview = repo.preview("Widget.render", "paint").unwrap();
    assert!(
        preview
            .qualified_name
            .ends_with("pkg/util.py::Widget.render")
    );
    let def = preview
        .edits
        .iter()
        .find(|e| e.site == "definition")
        .unwrap();
    assert_eq!(def.file, util_path);
    assert_eq!(def.line, 14);
    assert_eq!(def.column, Some(col_of("    def render(self):", "render")));
    let call = preview
        .edits
        .iter()
        .find(|e| e.site == "call" && e.file.ends_with("pkg/main.py"))
        .unwrap();
    assert_eq!(call.line, 10);
    // The column points at the attribute name, after the receiver.
    assert_eq!(
        call.column,
        Some(col_of("    return w.render() + render()", "w.render") + 2)
    );
    // The module-level `render()` is a different symbol and is not touched.
    assert!(edits_in(&preview, "pkg/main.py").len() == 1);
}

#[test]
fn method_calls_in_a_chain_or_an_fstring() {
    let repo = Repo::new();
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let main = "\
from pkg.util import Widget


def main():
    chained = (Widget()  # render it
               .render())
    return f\"render: {Widget().render()}\", chained
";
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol(
        "Function",
        "render",
        &util_path,
        14,
        15,
        "python",
        Some("Widget"),
    );
    repo.symbol("Function", "main", &main_path, 4, 7, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    // Both calls are dated by the line their expression starts on.
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "render",
        &main_path,
        5,
    );
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "render",
        &main_path,
        7,
    );

    let preview = repo.preview("Widget.render", "paint").unwrap();
    let main_edits: Vec<(i64, i64)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/main.py"))
        .map(|e| (e.line, e.column.unwrap()))
        .collect();
    assert_eq!(
        main_edits,
        vec![
            (6, col_of("               .render())", "render")),
            (
                7,
                col_of(
                    "    return f\"render: {Widget().render()}\", chained",
                    "Widget().render"
                ) + 9
            ),
        ]
    );
    // The receiver's line holds only the comment; it is never an edit.
    assert!(!main_edits.iter().any(|(line, _)| *line == 5));
}

#[test]
fn same_named_symbol_in_another_module() {
    // Ported from `test_same_named_symbol_in_another_module`: a bare name
    // shared by two symbols renames the first by file and line; the
    // qualified name pins the other.
    let repo = Repo::new();
    let other = "def helper():\n    return 'other'\n\n\ndef use():\n    return helper()\n";
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let other_path = repo.write("pkg/other.py", other);
    let other_user = repo.write(
        "pkg/other_user.py",
        "from pkg.other import helper\n\nOTHER = helper()\n",
    );
    let main_path = repo.write(
        "pkg/main.py",
        "from pkg.util import helper\n\nMAIN = helper(1)\n",
    );
    for f in [&util_path, &other_path, &other_user, &main_path] {
        repo.file_node(f);
    }
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.symbol("Function", "helper", &other_path, 1, 2, "python", None);
    repo.imports_module(&other_user, &other_path, 1);
    repo.imports_module(&main_path, &util_path, 1);

    // The first candidate by file and line is picked and named in the
    // preview; only that symbol's own sites are touched.
    let bare = repo.preview("helper", "double").unwrap();
    let picked = bare.qualified_name.clone();
    let picked_name = picked.rsplit('/').next().unwrap().to_string();
    assert!(picked_name.ends_with("other.py::helper") || picked_name.ends_with("util.py::helper"));
    let files: std::collections::HashSet<String> = bare
        .edits
        .iter()
        .map(|e| e.file.rsplit('/').next().unwrap().to_string())
        .collect();
    let expected = if picked_name.ends_with("other.py::helper") {
        std::collections::HashSet::from(["other.py".to_string(), "other_user.py".to_string()])
    } else {
        std::collections::HashSet::from(["util.py".to_string(), "main.py".to_string()])
    };
    assert_eq!(files, expected);

    // The qualified name pins the other symbol.
    let pinned = repo.preview("pkg/util.py::helper", "double").unwrap();
    assert!(pinned.qualified_name.ends_with("pkg/util.py::helper"));
    let files: std::collections::HashSet<String> = pinned
        .edits
        .iter()
        .map(|e| e.file.rsplit('/').next().unwrap().to_string())
        .collect();
    assert_eq!(
        files,
        std::collections::HashSet::from(["util.py".to_string(), "main.py".to_string()])
    );
}

#[test]
fn star_reexport_renames_the_home_modules_all() {
    let repo = Repo::new();
    let init = repo.write("pkg/__init__.py", "from .util import *\n");
    let util_content = format!("__all__ = ['helper', 'a']\n\n\n{UTIL_FULL}");
    let util = repo.write("pkg/util.py", &util_content);
    let use_path = repo.write(
        "app/use.py",
        "from pkg import helper\n\nVALUE = helper(3)\n",
    );
    for f in [&init, &util, &use_path] {
        repo.file_node(f);
    }
    repo.symbol("Function", "helper", &util, 4, 5, "python", None);
    repo.imports_module(&init, &util, 1);
    repo.imports_module(&use_path, &init, 1);

    let preview = repo.preview("helper", "double").unwrap();
    // The home module's __all__ decides what the star passes on, so it
    // follows the rename.
    let all_edit = preview
        .edits
        .iter()
        .find(|e| e.file.ends_with("pkg/util.py") && e.site == "__all__")
        .expect("__all__ entry renamed");
    assert_eq!(all_edit.line, 1);
    assert_eq!(
        all_edit.column,
        Some(col_of("__all__ = ['helper', 'a']", "helper"))
    );
    let use_edits: Vec<(i64, i64)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("app/use.py"))
        .map(|e| (e.line, e.column.unwrap()))
        .collect();
    assert_eq!(
        use_edits,
        vec![
            (1, col_of("from pkg import helper", "helper")),
            (3, col_of("VALUE = helper(3)", "helper")),
        ]
    );
}

#[test]
fn import_inside_a_function_and_non_call_uses() {
    let repo = Repo::new();
    let main = "\
from pkg.util import helper

CALLBACKS = [helper]


@staticmethod
def unused(x=helper):
    return x


def lazy():
    from pkg.util import helper
    return list(map(helper, [1, 2]))
";
    let util_path = repo.write("pkg/util.py", UTIL_FULL);
    let main_path = repo.write("pkg/main.py", main);
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    repo.symbol("Function", "main", &main_path, 1, 13, "python", None);
    repo.imports_module(&main_path, &util_path, 12);
    repo.imports_symbol(&main_path, &format!("{util_path}::helper"), 1);
    repo.edge(
        "CALLS",
        &format!("{main_path}::main"),
        "helper",
        &main_path,
        13,
    );

    let preview = repo.preview("helper", "double").unwrap();
    let main_edits: Vec<(i64, &str)> = preview
        .edits
        .iter()
        .filter(|e| e.file.ends_with("pkg/main.py"))
        .map(|e| (e.line, e.site.as_str()))
        .collect();
    assert_eq!(
        main_edits,
        vec![
            (1, "import"),
            (3, "reference"),
            (7, "reference"),
            (12, "import"),
            (13, "reference"),
        ]
    );
}

#[test]
fn stale_graph_previews_nothing() {
    // Ported from `test_stale_graph_after_apply_previews_nothing`: the file
    // no longer holds the symbol where the graph says it is.
    let repo = Repo::new();
    let util_path = repo.write("pkg/util.py", "def other():\n    pass\n");
    let main_path = repo.write(
        "pkg/main.py",
        "from pkg.util import helper\n\nVALUE = helper(1)\n",
    );
    repo.file_node(&util_path);
    repo.file_node(&main_path);
    repo.symbol("Function", "helper", &util_path, 1, 2, "python", None);
    repo.imports_module(&main_path, &util_path, 1);
    let result = repo.preview("helper", "double");
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("stale"));
}

// ---------------------------------------------------------------------------
// JavaScript family (ported from test_refactor.py)
// ---------------------------------------------------------------------------

#[test]
fn bare_callers_use_js_family_without_crossing_to_apex() {
    // A JS rename includes a TSX bare caller but not an Apex name collision;
    // no files exist on disk, so the edits keep the graph's lines.
    let repo = Repo::new();
    let format_js = repo
        .root
        .join("format.js")
        .to_string_lossy()
        .replace('\\', "/");
    let tsx = repo
        .root
        .join("caller.tsx")
        .to_string_lossy()
        .replace('\\', "/");
    let apex = repo
        .root
        .join("Caller.cls")
        .to_string_lossy()
        .replace('\\', "/");
    repo.file_node(&format_js);
    repo.file_node(&tsx);
    repo.file_node(&apex);
    repo.symbol(
        "Function",
        "formatValue",
        &format_js,
        1,
        5,
        "javascript",
        None,
    );
    repo.symbol("Function", "tsxCaller", &tsx, 1, 5, "tsx", None);
    repo.symbol("Function", "apexCaller", &apex, 1, 5, "apex", None);
    repo.edge(
        "CALLS",
        &format!("{tsx}::tsxCaller"),
        "formatValue",
        &tsx,
        3,
    );
    repo.edge(
        "CALLS",
        &format!("{apex}::apexCaller"),
        "formatValue",
        &apex,
        3,
    );

    let preview = repo.preview("formatValue", "renderValue").unwrap();
    let files: std::collections::HashSet<String> = preview
        .edits
        .iter()
        .map(|e| e.file.rsplit('/').next().unwrap().to_string())
        .collect();
    assert!(files.contains("caller.tsx"));
    assert!(!files.contains("Caller.cls"));
}

#[test]
fn js_named_imports_and_reexports() {
    // Ported from `test_named_aliased_namespace_and_barrel_imports` (the
    // parts that do not run the files): named, aliased and namespace imports,
    // a re-exporting barrel and a consumer of the barrel.
    let repo = Repo::new();
    let util = repo.write(
        "src/util.mjs",
        "export function helper(x) {\n  return x * 2;\n}\n",
    );
    let main = repo.write(
        "src/main.mjs",
        "\
import { helper } from './util.mjs';
import { helper as h2 } from \"./util.mjs\";
import * as U from './util.mjs';

const helperCount = 1; // helper
const table = { helper, label: 'helper' };
console.log(helper(1) + h2(2) + U.helper(3) + helperCount, table.helper(4));
",
    );
    let index = repo.write("src/index.mjs", "export { helper } from './util.mjs';\n");
    let consumer = repo.write(
        "src/consumer.mjs",
        "import { helper } from './index.mjs';\nexport const v = helper(9);\n",
    );
    for f in [&util, &main, &index, &consumer] {
        repo.file_node(f);
    }
    repo.symbol("Function", "helper", &util, 1, 3, "javascript", None);
    // Graph edges: main imports the module (line 1) and calls the bare name.
    repo.imports_module(&main, &util, 1);
    repo.edge("CALLS", &format!("{main}::main"), "helper", &main, 7);
    repo.imports_module(&consumer, &index, 1);

    let preview = repo.preview("src/util.mjs::helper", "double").unwrap();
    let by_file: std::collections::HashMap<String, Vec<(i64, i64, &str)>> = preview
        .edits
        .iter()
        .map(|e| {
            (
                e.file.rsplit('/').next().unwrap().to_string(),
                (e.line, e.column.unwrap_or(0), e.site.as_str()),
            )
        })
        .fold(std::collections::HashMap::new(), |mut acc, (f, v)| {
            acc.entry(f).or_default().push(v);
            acc
        });
    // The definition.
    assert_eq!(by_file["util.mjs"], vec![(1, 17, "definition")]);
    // Named import, aliased import, namespace object, the plain calls and
    // the shorthand `{ helper }`, which keeps its key and renames the value.
    let main_edits = &by_file["main.mjs"];
    assert!(main_edits.contains(&(1, 10, "import")));
    assert!(main_edits.contains(&(2, 10, "import")));
    assert!(main_edits.contains(&(6, 17, "reference"))); // shorthand value
    assert!(main_edits.contains(&(7, 13, "reference"))); // plain call
    assert!(main_edits.contains(&(7, 35, "attribute"))); // U.helper
    // `table.helper` finds the shorthand's key, which stays: not an edit.
    // Neither is the `helperCount` local nor the comment on line 5.
    assert_eq!(main_edits.len(), 5);
    // The re-export barrel and its consumer follow.
    assert_eq!(by_file["index.mjs"], vec![(1, 10, "export")]);
    assert_eq!(
        by_file["consumer.mjs"],
        vec![(1, 10, "import"), (2, 18, "reference")]
    );
}
