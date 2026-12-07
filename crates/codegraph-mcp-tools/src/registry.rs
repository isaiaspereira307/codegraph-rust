// ABOUTME: Multi-repo registry at $CODEGRAPH_HOME/registry.json (default ~/.codegraph).
// ABOUTME: Entries are raw JSON maps so unknown keys survive round trips; writes are atomic.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use codegraph_graph::graph_query::GraphQuery;
use codegraph_graph::sqlite_store::SqliteGraphStore;
use serde::Serialize;
use serde_json::{Map, Value};

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `$CODEGRAPH_HOME/registry.json` (non-empty after trim, `~` expanded), else
/// `<home>/.codegraph/registry.json`.
pub fn default_registry_path() -> PathBuf {
    let home = std::env::var("CODEGRAPH_HOME").unwrap_or_default();
    let home = home.trim();
    let dir = if home.is_empty() {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".codegraph")
    } else if home == "~" {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(home))
    } else if let Some(rest) = home.strip_prefix("~/") {
        dirs::home_dir().map_or_else(|| PathBuf::from(home), |h| h.join(rest))
    } else {
        PathBuf::from(home)
    };
    dir.join("registry.json")
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RepoEntry {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
}

impl RepoEntry {
    fn from_map(map: &Map<String, Value>) -> Option<Self> {
        let get = |k: &str| map.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            path: get("path")?,
            alias: get("alias"),
            data_dir: get("data_dir"),
        })
    }

    /// `<data_dir>/graph.db` when `data_dir` is set, else the in-repo database.
    pub fn db_path(&self) -> PathBuf {
        match &self.data_dir {
            Some(dir) => Path::new(dir).join("graph.db"),
            None => codegraph_graph::sqlite_store::db_path(Path::new(&self.path)),
        }
    }

    /// Alias, else the repository folder name.
    pub fn display_name(&self) -> String {
        if let Some(alias) = &self.alias {
            return alias.clone();
        }
        Path::new(&self.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }
}

pub struct Registry {
    path: PathBuf,
    repos: Vec<Map<String, Value>>,
    /// Set when the file exists but could not be read; mutations refuse to overwrite it.
    read_error: Option<String>,
}

impl Registry {
    pub fn load() -> Self {
        Self::load_from(&default_registry_path())
    }

    /// An invalid file loads as empty (and is overwritten on save). An unreadable file loads as
    /// empty for readers, but `register`/`unregister` refuse to replace it.
    pub fn load_from(path: &Path) -> Self {
        let mut read_error = None;
        let repos = match std::fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                match serde_json::from_str::<Value>(&text) {
                    Ok(Value::Object(mut obj)) => match obj.remove("repos") {
                        Some(Value::Array(items)) => items
                            .into_iter()
                            .filter_map(|v| match v {
                                Value::Object(m) if m.get("path").is_some_and(Value::is_string) => {
                                    Some(m)
                                }
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    },
                    _ => {
                        eprintln!(
                            "WARNING: Invalid registry file, starting fresh: {}",
                            path.display()
                        );
                        Vec::new()
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                eprintln!("WARNING: Unreadable registry file {}: {e}", path.display());
                read_error = Some(e.to_string());
                Vec::new()
            }
        };
        Self {
            path: path.to_path_buf(),
            repos,
            read_error,
        }
    }

    fn check_writable(&self) -> Result<()> {
        match &self.read_error {
            Some(e) => Err(anyhow!(
                "registry file {} could not be read: {e}",
                self.path.display()
            )),
            None => Ok(()),
        }
    }

    fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::json!({ "repos": self.repos });
        let mut text = serde_json::to_string_pretty(&body)?;
        text.push('\n');
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn register(
        &mut self,
        path: &Path,
        alias: Option<&str>,
        data_dir: Option<&Path>,
    ) -> Result<RepoEntry> {
        self.check_writable()?;
        let resolved = std::fs::canonicalize(path)
            .map_err(|_| anyhow!("Path is not a directory: {}", path.display()))?;
        if !resolved.is_dir() {
            return Err(anyhow!("Path is not a directory: {}", resolved.display()));
        }
        if ![".git", ".svn", codegraph_graph::sqlite_store::DATA_DIR]
            .iter()
            .any(|m| resolved.join(m).exists())
        {
            return Err(anyhow!(
                "Path does not look like a repository (no .git, .svn, or .codegraph): {}",
                resolved.display()
            ));
        }
        let str_path = resolved.to_string_lossy().into_owned();
        let data = data_dir.map(|d| {
            std::fs::canonicalize(d)
                .or_else(|_| std::path::absolute(d))
                .unwrap_or_else(|_| d.to_path_buf())
                .to_string_lossy()
                .into_owned()
        });
        let alias = alias.filter(|a| !a.is_empty());
        let idx = self
            .repos
            .iter()
            .position(|e| e.get("path").and_then(Value::as_str) == Some(&str_path));
        let entry = match idx {
            Some(i) => &mut self.repos[i],
            None => {
                let mut m = Map::new();
                m.insert("path".into(), Value::String(str_path));
                self.repos.push(m);
                self.repos.last_mut().expect("just pushed")
            }
        };
        if let Some(a) = alias {
            entry.insert("alias".into(), Value::String(a.to_owned()));
        }
        if let Some(d) = data {
            entry.insert("data_dir".into(), Value::String(d));
        }
        let result = RepoEntry::from_map(entry).expect("path is a string");
        self.save()?;
        Ok(result)
    }

    /// Matches the canonical path (if it resolves) or the alias; saves only on removal.
    pub fn unregister(&mut self, path_or_alias: &str) -> Result<bool> {
        self.check_writable()?;
        let resolved = std::fs::canonicalize(path_or_alias)
            .or_else(|_| std::path::absolute(path_or_alias))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let before = self.repos.len();
        self.repos.retain(|e| {
            let p = e.get("path").and_then(Value::as_str);
            let a = e.get("alias").and_then(Value::as_str);
            !(resolved.as_deref().is_some() && p == resolved.as_deref() || a == Some(path_or_alias))
        });
        if self.repos.len() < before {
            self.save()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn list(&self) -> Vec<RepoEntry> {
        self.repos.iter().filter_map(RepoEntry::from_map).collect()
    }

    pub fn find_by_alias(&self, alias: &str) -> Option<RepoEntry> {
        self.list()
            .into_iter()
            .find(|e| e.alias.as_deref() == Some(alias))
    }
}

const MAX_ECHOED_NAMES: usize = 20;
const MAX_NAME_LEN: usize = 256;
const MAX_CROSS_REPO_RESULTS: usize = 100;

/// Picks the entries named by `names`, in registry order. An explicit alias (across the whole
/// registry) wins over folder names; a name matching several entries selects all of them and is
/// reported as ambiguous. Returns `(selected, unknown, ambiguous)`.
pub fn select_repos(
    repos: &[RepoEntry],
    names: &[String],
) -> (Vec<RepoEntry>, Vec<String>, Vec<String>) {
    let mut by_alias: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    let mut by_folder: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for (i, entry) in repos.iter().enumerate() {
        if let Some(alias) = entry.alias.as_deref().filter(|a| !a.is_empty()) {
            by_alias.entry(alias).or_default().push(i);
        }
        let folder = Path::new(&entry.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        by_folder.entry(folder).or_default().push(i);
    }
    let mut wanted = std::collections::BTreeSet::new();
    let (mut unknown, mut ambiguous) = (Vec::new(), Vec::new());
    for name in names {
        let matches = by_alias
            .get(name.as_str())
            .or_else(|| by_folder.get(name.as_str()));
        match matches {
            Some(m) if !m.is_empty() => {
                wanted.extend(m.iter().copied());
                if m.len() > 1 {
                    ambiguous.push(name.clone());
                }
            }
            _ => unknown.push(name.clone()),
        }
    }
    let selected = wanted.into_iter().map(|i| repos[i].clone()).collect();
    (selected, unknown, ambiguous)
}

/// CRG `_sanitize_name`: strip control chars except tab/newline, cap at 256 chars.
fn sanitize_name(s: &str) -> String {
    s.chars()
        .filter(|c| matches!(c, '\t' | '\n') || (*c as u32) >= 0x20)
        .take(MAX_NAME_LEN)
        .collect()
}

/// Bounded echo of caller-supplied names: `(shown, total, truncated)`.
pub(crate) fn echoed(names: &[String]) -> (Vec<String>, usize, bool) {
    let total = names.len();
    let shown = names
        .iter()
        .take(MAX_ECHOED_NAMES)
        .map(|n| sanitize_name(n))
        .collect();
    (shown, total, total > MAX_ECHOED_NAMES)
}

fn shown_of(shown: usize, total: usize) -> String {
    if shown < total {
        format!(", showing {shown} of {total}")
    } else {
        String::new()
    }
}

#[derive(Clone, Debug)]
pub struct CrossRepoParams {
    pub query: String,
    pub kind: Option<String>,
    pub limit: usize,
    pub max_results: usize,
    pub repos: Option<Vec<String>>,
}

impl CrossRepoParams {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            kind: None,
            limit: 20,
            max_results: 50,
            repos: None,
        }
    }
}

async fn search_one(entry: &RepoEntry, params: &CrossRepoParams) -> Option<Vec<Value>> {
    let db = entry.db_path();
    if !db.exists() {
        return None;
    }
    let result = async {
        let store = SqliteGraphStore::open_at(&db, Path::new(&entry.path))?;
        let found = GraphQuery::new(store)
            .search_nodes_filtered(&params.query, params.kind.as_deref(), params.limit)
            .await?;
        found
            .iter()
            .map(serde_json::to_value)
            .collect::<serde_json::Result<Vec<_>>>()
            .map_err(anyhow::Error::from)
    }
    .await;
    match result {
        Ok(found) => Some(found),
        Err(e) => {
            tracing::warn!("Search failed for {}: {e}", entry.path);
            None
        }
    }
}

/// Searches every selected registered repository and merges by `(local_rank, registry_index)`:
/// scores from different indexes are not comparable.
pub async fn cross_repo_search(registry: &Registry, params: &CrossRepoParams) -> Result<Value> {
    if params.limit < 1 {
        bail!("limit must be an integer greater than or equal to 1");
    }
    if params.max_results < 1 {
        bail!("max_results must be an integer greater than or equal to 1");
    }
    let all = registry.list();
    if all.is_empty() {
        return Ok(serde_json::json!({
            "status": "ok",
            "summary": "No repositories registered. Use 'register' to add repos.",
            "results": [],
        }));
    }

    let names = params.repos.as_deref().filter(|r| !r.is_empty());
    let (mut unknown_part, mut ambiguous_part) = (None, None);
    let selected = match names {
        Some(names) => {
            let (selected, unknown, ambiguous) = select_repos(&all, names);
            let (u, ut, utr) = echoed(&unknown);
            let (a, at, atr) = echoed(&ambiguous);
            unknown_part = Some((u, ut, utr));
            ambiguous_part = Some((a, at, atr));
            if selected.is_empty() {
                return Ok(serde_json::json!({
                    "status": "ok",
                    "summary": format!(
                        "No registered repository matches the {ut} name(s) given. \
                         Use 'repos' to list the registry."
                    ),
                    "results": [],
                    "total": 0,
                    "truncated": false,
                    "repos_searched": [],
                    "unknown": unknown_part.as_ref().map(|p| &p.0),
                    "unknown_total": ut,
                    "unknown_truncated": utr,
                    "ambiguous": ambiguous_part.as_ref().map(|p| &p.0),
                    "ambiguous_total": at,
                    "ambiguous_truncated": atr,
                }));
            }
            selected
        }
        None => all,
    };

    let mut ranked: Vec<(usize, usize, Value)> = Vec::new();
    let mut searched: Vec<String> = Vec::new();
    for (repo_index, entry) in selected.iter().enumerate() {
        let Some(found) = search_one(entry, params).await else {
            continue;
        };
        let name = entry.display_name();
        for (rank, mut value) in found.into_iter().enumerate() {
            if let Value::Object(map) = &mut value {
                map.insert("repo".into(), Value::String(name.clone()));
                map.insert("repo_path".into(), Value::String(entry.path.clone()));
            }
            ranked.push((rank, repo_index, value));
        }
        searched.push(name);
    }
    ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    let total = ranked.len();
    let cap = params.max_results.min(MAX_CROSS_REPO_RESULTS);
    let results: Vec<Value> = ranked.into_iter().take(cap).map(|(_, _, v)| v).collect();
    let truncated = total > cap;

    let mut notes = String::new();
    if let Some((_, t, _)) = &unknown_part
        && *t > 0
    {
        notes.push_str(&format!("; {t} name(s) matched no repository"));
    }
    if let Some((_, t, _)) = &ambiguous_part
        && *t > 0
    {
        notes.push_str(&format!("; {t} name(s) matched several"));
    }
    let mut response = serde_json::json!({
        "status": "ok",
        "summary": format!(
            "Found {total} result(s) across {} repo(s) for '{}'{}{notes}",
            searched.len(),
            params.query,
            shown_of(results.len(), total),
        ),
        "results": results,
        "total": total,
        "truncated": truncated,
        "repos_searched": searched,
    });
    if let (Some((u, ut, utr)), Some((a, at, atr))) = (unknown_part, ambiguous_part) {
        let map = response.as_object_mut().expect("object");
        map.insert("unknown".into(), serde_json::json!(u));
        map.insert("unknown_total".into(), ut.into());
        map.insert("unknown_truncated".into(), utr.into());
        map.insert("ambiguous".into(), serde_json::json!(a));
        map.insert("ambiguous_total".into(), at.into());
        map.insert("ambiguous_truncated".into(), atr.into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use codegraph_graph::sqlite_store::SqliteGraphStore;
    use std::fs;
    use tempfile::TempDir;

    fn repo(dir: &TempDir, name: &str) -> PathBuf {
        let p = dir.path().join(name);
        fs::create_dir_all(p.join(".git")).unwrap();
        p
    }

    #[test]
    fn unreadable_registry_is_not_overwritten() {
        let tmp = TempDir::new().unwrap();
        let reg_path = tmp.path().join("registry.json");
        fs::create_dir_all(&reg_path).unwrap();
        let r = repo(&tmp, "repo");
        let mut reg = Registry::load_from(&reg_path);
        assert!(reg.list().is_empty());
        let err = reg.register(&r, None, None).unwrap_err();
        assert!(err.to_string().contains("could not be read"), "{err}");
        assert!(reg.unregister("x").is_err());
        assert!(reg_path.is_dir());
    }

    #[test]
    fn register_rejects_non_repo() {
        let tmp = TempDir::new().unwrap();
        let plain = tmp.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let mut reg = Registry::load_from(&tmp.path().join("registry.json"));
        let err = reg.register(&plain, None, None).unwrap_err();
        assert!(err.to_string().contains("does not look like a repository"));
    }

    #[test]
    fn register_is_idempotent_and_updates_alias() {
        let tmp = TempDir::new().unwrap();
        let r = repo(&tmp, "repo");
        let mut reg = Registry::load_from(&tmp.path().join("registry.json"));
        reg.register(&r, None, None).unwrap();
        reg.register(&r.join("../repo"), Some("x"), None).unwrap();
        let list = reg.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].alias.as_deref(), Some("x"));
    }

    #[test]
    fn unregister_by_alias_and_by_path() {
        let tmp = TempDir::new().unwrap();
        let (a, b) = (repo(&tmp, "a"), repo(&tmp, "b"));
        let mut reg = Registry::load_from(&tmp.path().join("registry.json"));
        reg.register(&a, Some("aa"), None).unwrap();
        reg.register(&b, None, None).unwrap();
        assert!(reg.unregister("aa").unwrap());
        assert!(!reg.unregister("aa").unwrap());
        assert!(reg.unregister(b.to_str().unwrap()).unwrap());
        assert!(reg.list().is_empty());
    }

    #[test]
    fn invalid_registry_loads_empty() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("registry.json");
        fs::write(&file, "{not json").unwrap();
        let mut reg = Registry::load_from(&file);
        assert!(reg.list().is_empty());
        reg.register(&repo(&tmp, "r"), None, None).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["repos"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn round_trip_keeps_unknown_keys() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("registry.json");
        let first = repo(&tmp, "first");
        let content = serde_json::json!({"repos": [{"path": first.to_str().unwrap(), "extra": 1}]});
        fs::write(&file, content.to_string()).unwrap();
        let mut reg = Registry::load_from(&file);
        reg.register(&repo(&tmp, "second"), None, None).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"extra\": 1"), "{text}");
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn codegraph_home_env_redirects_path() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TempDir::new().unwrap();
        let prev = std::env::var_os("CODEGRAPH_HOME");
        // SAFETY: serialized by ENV_LOCK; no other test thread touches CODEGRAPH_HOME.
        unsafe { std::env::set_var("CODEGRAPH_HOME", tmp.path()) };
        let got = default_registry_path();
        match prev {
            Some(v) => unsafe { std::env::set_var("CODEGRAPH_HOME", v) },
            None => unsafe { std::env::remove_var("CODEGRAPH_HOME") },
        }
        assert_eq!(got, tmp.path().join("registry.json"));
    }

    fn entry(path: &str, alias: Option<&str>) -> RepoEntry {
        RepoEntry {
            path: path.into(),
            alias: alias.map(str::to_owned),
            data_dir: None,
        }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn select_repos_alias_beats_folder() {
        let repos = [entry("/w/billing", None), entry("/w/x", Some("billing"))];
        let (sel, unknown, amb) = select_repos(&repos, &names(&["billing"]));
        assert_eq!(sel, vec![repos[1].clone()]);
        assert!(unknown.is_empty() && amb.is_empty());
    }

    #[test]
    fn select_repos_folder_name_matches_all() {
        let repos = [entry("/a/api", None), entry("/b/api", None)];
        let (sel, _, amb) = select_repos(&repos, &names(&["api"]));
        assert_eq!(sel.len(), 2);
        assert_eq!(amb, vec!["api"]);
    }

    #[test]
    fn select_repos_unknown_reported() {
        let repos = [entry("/a/api", None)];
        let (sel, unknown, _) = select_repos(&repos, &names(&["nope"]));
        assert!(sel.is_empty());
        assert_eq!(unknown, vec!["nope"]);
    }

    fn widget(n: u128, name: &str) -> codegraph_core::CodeNode {
        let mut node = codegraph_core::CodeNode::new(
            name,
            Some(codegraph_core::NodeType::Function),
            Some(codegraph_core::Language::Rust),
            codegraph_core::Location {
                file_path: "f.rs".to_string(),
                line: n as u32,
                column: 0,
                end_line: Some(n as u32 + 1),
                end_column: None,
            },
        );
        node.id = uuid::Uuid::from_u128(n);
        node
    }

    /// Indexed repo `name` containing `widget_<name>_a` and `widget_<name>_b`.
    async fn indexed_repo(dir: &TempDir, name: &str, seed: u128) -> RepoEntry {
        let p = repo(dir, name);
        let store = SqliteGraphStore::open(&p).unwrap();
        store
            .upsert_nodes_batch(&[
                widget(seed, &format!("widget_{name}_a")),
                widget(seed + 1, &format!("widget_{name}_b")),
            ])
            .await
            .unwrap();
        store.finalize("full").await.unwrap();
        entry(p.to_str().unwrap(), None)
    }

    fn registry_of(dir: &TempDir, entries: &[RepoEntry]) -> Registry {
        let repos = entries
            .iter()
            .map(|e| match serde_json::to_value(e).unwrap() {
                Value::Object(m) => m,
                _ => unreachable!(),
            })
            .collect();
        Registry {
            path: dir.path().join("registry.json"),
            repos,
            read_error: None,
        }
    }

    #[tokio::test]
    async fn merges_by_local_rank_then_registry_order() {
        let tmp = TempDir::new().unwrap();
        let r0 = indexed_repo(&tmp, "r0", 10).await;
        let r1 = indexed_repo(&tmp, "r1", 20).await;
        let reg = registry_of(&tmp, &[r0, r1]);
        let out = cross_repo_search(&reg, &CrossRepoParams::new("widget"))
            .await
            .unwrap();
        let got: Vec<(String, String)> = out["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["repo"].as_str().unwrap().to_owned(),
                    r["name"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("r0", "widget_r0_a"),
                ("r1", "widget_r1_a"),
                ("r0", "widget_r0_b"),
                ("r1", "widget_r1_b")
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        assert!(out["results"][0]["repo_path"].is_string());
        assert_eq!(out["repos_searched"], serde_json::json!(["r0", "r1"]));
    }

    #[tokio::test]
    async fn skips_missing_and_unopenable_repos() {
        let tmp = TempDir::new().unwrap();
        let r0 = indexed_repo(&tmp, "r0", 10).await;
        let r1 = indexed_repo(&tmp, "r1", 20).await;
        let missing = entry(repo(&tmp, "missing").to_str().unwrap(), None);
        let bad = indexed_repo(&tmp, "bad", 30).await;
        {
            let conn = rusqlite::Connection::open(bad.db_path()).unwrap();
            conn.execute(
                "UPDATE metadata SET value = '9' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
        }
        let reg = registry_of(&tmp, &[r0, r1, missing, bad]);
        let out = cross_repo_search(&reg, &CrossRepoParams::new("widget"))
            .await
            .unwrap();
        assert_eq!(out["status"], "ok");
        assert_eq!(out["repos_searched"], serde_json::json!(["r0", "r1"]));
    }

    #[tokio::test]
    async fn max_results_caps_and_reports_total() {
        let tmp = TempDir::new().unwrap();
        let r0 = indexed_repo(&tmp, "r0", 10).await;
        let r1 = indexed_repo(&tmp, "r1", 20).await;
        let reg = registry_of(&tmp, &[r0, r1]);
        let mut p = CrossRepoParams::new("widget");
        p.max_results = 1;
        let out = cross_repo_search(&reg, &p).await.unwrap();
        assert_eq!(out["results"].as_array().unwrap().len(), 1);
        assert_eq!(out["total"], 4);
        assert_eq!(out["truncated"], true);
        assert!(
            out["summary"]
                .as_str()
                .unwrap()
                .ends_with(", showing 1 of 4")
        );
    }

    #[tokio::test]
    async fn echoed_names_are_bounded() {
        let tmp = TempDir::new().unwrap();
        let r0 = indexed_repo(&tmp, "r0", 10).await;
        let reg = registry_of(&tmp, &[r0]);
        let mut given: Vec<String> = (0..24).map(|i| format!("nope{i}")).collect();
        given.insert(0, "x".repeat(300));
        let mut p = CrossRepoParams::new("widget");
        p.repos = Some(given);
        let out = cross_repo_search(&reg, &p).await.unwrap();
        let unknown = out["unknown"].as_array().unwrap();
        assert_eq!(unknown.len(), 20);
        assert_eq!(out["unknown_total"], 25);
        assert_eq!(out["unknown_truncated"], true);
        assert!(unknown.iter().all(|n| n.as_str().unwrap().len() <= 256));
        assert_eq!(sanitize_name(&"x".repeat(300)).len(), 256);
    }

    #[test]
    fn unregister_deleted_repo_by_path() {
        let tmp = TempDir::new().unwrap();
        let r = repo(&tmp, "gone");
        let mut reg = Registry::load_from(&tmp.path().join("registry.json"));
        reg.register(&r, None, None).unwrap();
        let stored = reg.list()[0].path.clone();
        fs::remove_dir_all(&r).unwrap();
        assert!(reg.unregister(&stored).unwrap());
        assert!(reg.list().is_empty());
    }
}
