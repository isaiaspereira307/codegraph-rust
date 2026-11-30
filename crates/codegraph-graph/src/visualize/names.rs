// ABOUTME: Resolves short or module-style edge endpoints to node qualified names.
// ABOUTME: Port of _NameIndex, _build_name_index, _name_index_keys and _resolve_target (visualization.py).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// The fields of a payload node that name resolution reads.
pub(crate) struct NameEntry<'a> {
    pub qualified_name: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub file_path: &'a str,
}

/// Short names to qualified names, in node order (duplicates kept, as in the CRG).
#[derive(Default)]
pub(crate) struct NameIndex {
    candidates: HashMap<String, Vec<String>>,
    sorted: HashMap<String, OnceLock<Vec<String>>>,
}

impl NameIndex {
    pub(crate) fn build<'a>(nodes: impl IntoIterator<Item = NameEntry<'a>>) -> Self {
        let mut candidates: HashMap<String, Vec<String>> = HashMap::new();
        for node in nodes {
            for key in name_index_keys(&node) {
                candidates
                    .entry(key)
                    .or_default()
                    .push(node.qualified_name.to_string());
            }
        }
        let sorted = candidates
            .keys()
            .map(|k| (k.clone(), OnceLock::new()))
            .collect();
        Self { candidates, sorted }
    }

    fn get(&self, key: &str) -> Option<&[String]> {
        self.candidates.get(key).map(Vec::as_slice)
    }

    /// The candidate for `key` starting with `prefix`, if exactly one does.
    fn only_under_prefix(&self, key: &str, prefix: &str) -> Option<&str> {
        let ranked = self.sorted.get(key)?.get_or_init(|| {
            let mut ranked = self.candidates[key].clone();
            ranked.sort();
            ranked
        });
        // Strings sharing a prefix sit together in sorted order, the shortest first.
        let start = ranked.partition_point(|c| c.as_str() < prefix);
        let first = ranked.get(start).filter(|c| c.starts_with(prefix))?;
        if ranked.get(start + 1).is_some_and(|c| c.starts_with(prefix)) {
            return None;
        }
        Some(first)
    }
}

/// Every short or module-style name that can refer to `node`.
fn name_index_keys(node: &NameEntry) -> Vec<String> {
    let qn = node.qualified_name;
    let mut keys = vec![node.name.to_string()];
    // "file::name" suffix (e.g. "cli.py::main").
    if qn.contains("::") {
        keys.push(qn.rsplit('/').next().unwrap_or(qn).to_string());
    }
    let fp = node.file_path;
    if !fp.is_empty() {
        let module = fp.replace('/', ".").replace(".py", "");
        if node.kind == "File" {
            // Every path suffix too, so C/C++ bare includes resolve.
            let parts: Vec<&str> = fp.split(['\\', '/']).collect();
            keys.push(module);
            for i in 0..parts.len() {
                let suffix = parts[i..].join("/");
                if !suffix.is_empty() {
                    keys.push(suffix);
                }
            }
        } else {
            keys.push(format!("{module}.{}", node.name));
        }
    }
    keys
}

/// Resolves an edge endpoint to a qualified name, or `None` when nothing matches.
pub(crate) fn resolve_target(
    target: &str,
    source: &str,
    seen_qn: &HashSet<String>,
    index: &NameIndex,
) -> Option<String> {
    if seen_qn.contains(target) {
        return Some(target.to_string());
    }
    let candidates = index.get(target).filter(|c| !c.is_empty())?;
    if candidates.len() == 1 {
        return Some(candidates[0].clone());
    }
    // Prefer a node in the same file as the source.
    let src_file = source.split("::").next().unwrap_or(source);
    if let Some(same_file) = index.only_under_prefix(target, src_file) {
        return Some(same_file.to_string());
    }
    // Then one in the same directory.
    let src_dir = src_file.rsplit_once('/').map_or("", |(dir, _)| dir);
    if let Some(same_dir) = index.only_under_prefix(target, src_dir) {
        return Some(same_dir.to_string());
    }
    // Ambiguous: the first match rather than dropping the edge.
    Some(candidates[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(qn: &'a str, name: &'a str, kind: &'a str, fp: &'a str) -> NameEntry<'a> {
        NameEntry {
            qualified_name: qn,
            name,
            kind,
            file_path: fp,
        }
    }

    #[test]
    fn keys_cover_names_suffixes_and_modules() {
        let keys = name_index_keys(&entry(
            "src/app/cli.py::main",
            "main",
            "Function",
            "src/app/cli.py",
        ));
        assert_eq!(keys, ["main", "cli.py::main", "src.app.cli.main"]);
        let keys = name_index_keys(&entry("/r/a.py", "/r/a.py", "File", "/r/a.py"));
        assert_eq!(keys, ["/r/a.py", ".r.a", "/r/a.py", "r/a.py", "a.py"]);
    }

    #[test]
    fn resolve_prefers_same_file_then_same_dir_then_first() {
        let nodes = [
            entry("d1/a.py::f", "f", "Function", "d1/a.py"),
            entry("d1/b.py::f", "f", "Function", "d1/b.py"),
            entry("d2/c.py::f", "f", "Function", "d2/c.py"),
        ];
        let seen: HashSet<String> = nodes.iter().map(|n| n.qualified_name.to_string()).collect();
        let index = NameIndex::build(nodes);
        let r = |t: &str, s: &str| resolve_target(t, s, &seen, &index);
        assert_eq!(r("d1/a.py::f", "x").as_deref(), Some("d1/a.py::f"));
        assert_eq!(r("f", "d1/b.py::g").as_deref(), Some("d1/b.py::f"));
        assert_eq!(r("f", "d2/z.py::g").as_deref(), Some("d2/c.py::f"));
        assert_eq!(r("f", "d1/z.py::g").as_deref(), Some("d1/a.py::f"));
        assert_eq!(r("nope", "d1/a.py::g"), None);
    }
}
