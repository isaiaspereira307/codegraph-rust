// ABOUTME: Multi-repo registry at $CRG_HOME/registry.json (or ~/.code-review-graph), shared with code-review-graph.
// ABOUTME: Entries are raw JSON maps so unknown keys survive round trips; writes are atomic.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::{Map, Value};

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `$CRG_HOME/registry.json` (non-empty after trim, `~` expanded), else
/// `<home>/.code-review-graph/registry.json`.
pub fn default_registry_path() -> PathBuf {
    let home = std::env::var("CRG_HOME").unwrap_or_default();
    let home = home.trim();
    let dir = if home.is_empty() {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".code-review-graph")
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
}

impl Registry {
    pub fn load() -> Self {
        Self::load_from(&default_registry_path())
    }

    /// An unreadable or invalid file loads as empty.
    pub fn load_from(path: &Path) -> Self {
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
                        tracing::warn!("Invalid registry file, starting fresh: {}", path.display());
                        Vec::new()
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                tracing::warn!("Unreadable registry file {}: {e}", path.display());
                Vec::new()
            }
        };
        Self {
            path: path.to_path_buf(),
            repos,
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
        let resolved = std::fs::canonicalize(path)
            .map_err(|_| anyhow!("Path is not a directory: {}", path.display()))?;
        if !resolved.is_dir() {
            return Err(anyhow!("Path is not a directory: {}", resolved.display()));
        }
        if ![".git", ".svn", ".code-review-graph"]
            .iter()
            .any(|m| resolved.join(m).exists())
        {
            return Err(anyhow!(
                "Path does not look like a repository (no .git, .svn, or .code-review-graph): {}",
                resolved.display()
            ));
        }
        let str_path = resolved.to_string_lossy().into_owned();
        let data = data_dir.map(|d| {
            std::fs::canonicalize(d)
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
        let resolved = std::fs::canonicalize(path_or_alias)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn repo(dir: &TempDir, name: &str) -> PathBuf {
        let p = dir.path().join(name);
        fs::create_dir_all(p.join(".git")).unwrap();
        p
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
    fn crg_home_env_redirects_path() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = TempDir::new().unwrap();
        let prev = std::env::var_os("CRG_HOME");
        // SAFETY: serialized by ENV_LOCK; no other test thread touches CRG_HOME.
        unsafe { std::env::set_var("CRG_HOME", tmp.path()) };
        let got = default_registry_path();
        match prev {
            Some(v) => unsafe { std::env::set_var("CRG_HOME", v) },
            None => unsafe { std::env::remove_var("CRG_HOME") },
        }
        assert_eq!(got, tmp.path().join("registry.json"));
    }
}
