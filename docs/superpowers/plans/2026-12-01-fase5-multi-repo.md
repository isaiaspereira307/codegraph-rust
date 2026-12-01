# Fase 5 — Multi-repo Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port the code-review-graph (CRG v2.4.0) multi-repo registry: CLI `register`/`unregister`/`repos` and MCP tools `list_repos` and `cross_repo_search`.

**Architecture:** A `registry` module in `codegraph-mcp-tools` reads and writes the same JSON file the CRG uses (`$CRG_HOME/registry.json`, else `~/.code-review-graph/registry.json`), so both tools share one registry. `cross_repo_search` opens each selected repository's `graph.db`, runs the existing FTS5 search (with a new `kind` filter) and merges results by local rank. Both tools run through `GraphToolExecutor` but are never cached (the registry is not covered by the database change marker).

**Tech Stack:** Rust, serde_json, rusqlite (via `SqliteGraphStore`), clap, rmcp.

**Spec:** CRG source is the spec: `../code-review-graph/code_review_graph/registry.py` (class `Registry`, `resolve_repo`), `../code-review-graph/code_review_graph/tools/registry_tools.py` (`list_repos_func`, `_select_repos`, `_echoed`, `cross_repo_search_func`), CLI handler `../code-review-graph/code_review_graph/cli.py:3038-3075`, parser `cli.py:2268-2283`. Read them before each task.

## Global Constraints

- Registry file: `$CRG_HOME/registry.json` when `CRG_HOME` is set and non-empty after trim (expand `~`), else `<home>/.code-review-graph/registry.json`. Format `{"repos": [{"path": "...", "alias"?: "...", "data_dir"?: "..."}]}`, written with 2-space indent and a trailing newline. Unknown keys inside entries must survive a load/save round trip (store entries as `serde_json::Map`, not a closed struct).
- An unreadable/invalid registry file loads as empty (warn), as in CRG `_load`.
- Writes are atomic: write `registry.json.tmp` in the same dir, then rename.
- Paths stored canonicalized (`std::fs::canonicalize`), as CRG `Path.resolve()`.
- `register` accepts a directory containing `.git`, `.svn` or `.code-review-graph`; else error `Path does not look like a repository (no .git, .svn, or .code-review-graph): <path>`; non-dir: `Path is not a directory: <path>`.
- Database for an entry: `<data_dir>/graph.db` when `data_dir` is set, else `codegraph_graph::sqlite_store::db_path(path)`.
- `cross_repo_search` defaults: `limit` 20 per repo, `max_results` 50, hard cap 100; echoed name lists capped at 20 and each name truncated to 256 chars. `limit`/`max_results` must be ≥ 1 (error otherwise).
- No `serve --multi-repo` / per-call `repo_root` in this plan (the Rust server serves its cwd); record it as deferred in `PLANO.md`.
- New files start with two `// ABOUTME:` lines. `cargo fmt --all`, max_width 100.

## Review Focus

- Registry file missing or with invalid JSON → `repos` prints "No repositories registered." and `register` creates/overwrites cleanly (Task 1 test `invalid_registry_loads_empty`).
- Registered repo whose `graph.db` is missing, or was written by CRG schema v9 → skipped, not an error for the whole call; it does not appear in `repos_searched` (Task 2 test `skips_missing_and_unopenable_repos`).
- Two registered checkouts with the same folder name → a name selects both and is listed in `ambiguous` (Task 2 test `select_repos_folder_name_matches_all`).
- Alias of one entry equal to the folder name of another → alias wins over folder (Task 2 test `select_repos_alias_beats_folder`).
- Registering the same path twice (or via a relative path / symlink) → one entry, alias updated (Task 1 test `register_is_idempotent_and_updates_alias`).

---

### Task 1: Registry module + CLI `register`/`unregister`/`repos`

**Files:**
- Create: `crates/codegraph-mcp-tools/src/registry.rs`
- Modify: `crates/codegraph-mcp-tools/src/lib.rs` (add `pub mod registry;`)
- Modify: `crates/codegraph-mcp-server/src/bin/codegraph.rs` (three `Commands` variants + handlers, dispatched before the async runtime/config like `Doctor`)
- Test: unit tests in `registry.rs`; `crates/codegraph-mcp-server/tests/registry_cli.rs`

**Interfaces:**
- Produces:
  - `pub fn default_registry_path() -> PathBuf`
  - `pub struct Registry { path: PathBuf, repos: Vec<serde_json::Map<String, Value>> }`
  - `impl Registry { pub fn load() -> Self; pub fn load_from(path: &Path) -> Self; pub fn register(&mut self, path: &Path, alias: Option<&str>, data_dir: Option<&Path>) -> anyhow::Result<RepoEntry>; pub fn unregister(&mut self, path_or_alias: &str) -> anyhow::Result<bool>; pub fn list(&self) -> Vec<RepoEntry>; pub fn find_by_alias(&self, alias: &str) -> Option<RepoEntry> }`
  - `#[derive(Clone, Debug, PartialEq, Serialize)] pub struct RepoEntry { pub path: String, #[serde(skip_serializing_if = "Option::is_none")] pub alias: Option<String>, #[serde(skip_serializing_if = "Option::is_none")] pub data_dir: Option<String> }`
  - `impl RepoEntry { pub fn db_path(&self) -> PathBuf; pub fn display_name(&self) -> String /* alias, else folder name */ }`
  - `unregister` matches canonical path (if it resolves) OR alias, removes all matches, saves only if something was removed.

- [ ] **Step 1: Write failing unit tests in `registry.rs`** (each uses a `tempfile::TempDir` for the registry path and repos with `.git` dirs)
  - `register_rejects_non_repo`: dir without markers → `Err` whose message contains `does not look like a repository`.
  - `register_is_idempotent_and_updates_alias`: register `repo` with no alias, then `repo/../repo` with alias `x` → `list().len() == 1`, alias `Some("x")`.
  - `unregister_by_alias_and_by_path`: returns `true` then `false` for the second call.
  - `invalid_registry_loads_empty`: file content `{not json` → `list()` empty; a later `register` writes valid JSON.
  - `round_trip_keeps_unknown_keys`: file with entry `{"path": P, "extra": 1}` → after `register` of another repo, file still contains `"extra": 1`.
  - `crg_home_env_redirects_path`: with `CRG_HOME=<tmp>` → `default_registry_path() == <tmp>/registry.json` (serialize env tests with a static `Mutex`).
- [ ] **Step 2:** `cargo test -p codegraph-mcp-tools registry` → FAIL (module missing).
- [ ] **Step 3: Implement `registry.rs`** per Interfaces and Global Constraints. Add `dirs` (workspace dep) to `codegraph-mcp-tools/Cargo.toml` for the home dir; add `anyhow` if not already there.
- [ ] **Step 4:** `cargo test -p codegraph-mcp-tools registry` → PASS.
- [ ] **Step 5: Write failing CLI test `tests/registry_cli.rs`** (run the built `codegraph` binary with `CRG_HOME` set to a temp dir):
  - `register_unregister_repos_roundtrip`: `codegraph register <repo> --alias app` → exit 0, stdout `Registered: <canonical> (alias: app)`; `codegraph repos` → stdout contains `  <canonical>  (app)`; `codegraph unregister app` → `Unregistered: app`; again → exit 1, `Not found: app`; `codegraph repos` → `No repositories registered.` and `Use: codegraph register <path> [--alias name]`.
  - `register_bad_path_exits_1`: non-repo dir → exit 1, stderr contains `does not look like a repository`.
  - `repos_shows_missing_data_dir`: registry file with `data_dir` pointing at a nonexistent dir → line `    data_dir: <dir> [MISSING]`.
- [ ] **Step 6:** `cargo test -p codegraph-mcp-server --test registry_cli` → FAIL.
- [ ] **Step 7: Add `Commands::Register { path: PathBuf, #[arg(long)] alias: Option<String> }`, `Commands::Unregister { path_or_alias: String }`, `Commands::Repos`** with CRG's help strings and output (`cli.py:3043-3074`, with `code-review-graph` replaced by `codegraph`). Errors go to stderr, exit 1.
- [ ] **Step 8:** `cargo test -p codegraph-mcp-server --test registry_cli` → PASS.
- [ ] **Step 9: Commit** `feat(registry): multi-repo registry and register/unregister/repos CLI`.

### Task 2: `cross_repo_search` core (kind filter + merge)

**Files:**
- Modify: `crates/codegraph-graph/src/graph_query/search.rs` (kind filter)
- Modify: `crates/codegraph-mcp-tools/src/registry.rs` (selection + search)
- Test: unit tests in both files

**Interfaces:**
- Consumes: `Registry`, `RepoEntry` (Task 1).
- Produces:
  - `GraphQuery::search_nodes_filtered(&self, query: &str, kind: Option<&str>, limit: usize) -> Result<Vec<NodeReference>>`; `search_nodes(q, l)` becomes `search_nodes_filtered(q, None, l)`. Filter in SQL: `AND (?3 IS NULL OR n.kind = ?3)` before `ORDER BY`.
  - `pub fn select_repos(repos: &[RepoEntry], names: &[String]) -> (Vec<RepoEntry>, Vec<String> /*unknown*/, Vec<String> /*ambiguous*/)` — port of `_select_repos` (explicit alias namespace first across the whole registry, else folder name; multi-match selects all and is ambiguous; registry order kept).
  - `pub struct CrossRepoParams { pub query: String, pub kind: Option<String>, pub limit: usize, pub max_results: usize, pub repos: Option<Vec<String>> }`
  - `pub async fn cross_repo_search(registry: &Registry, params: &CrossRepoParams) -> anyhow::Result<serde_json::Value>` — returns CRG's response shape (`status`, `summary`, `results`, `total`, `truncated`, `repos_searched`, and when `repos` given `unknown`, `unknown_total`, `unknown_truncated`, `ambiguous`, `ambiguous_total`, `ambiguous_truncated`). Each result is the serialized `NodeReference` plus `"repo": display_name` and `"repo_path": path`. Merge sort key `(local_rank, repo_index)`. Summaries copied from `cross_repo_search_func` (empty registry, no-name-matched, normal with `, showing N of M` and the unknown/ambiguous notes).
  - Opening a repo: skip if `db_path()` does not exist; open with `SqliteGraphStore::open_at(&db, Path::new(&entry.path))`; any open/search error → `tracing::warn!` and skip.

- [ ] **Step 1: Failing test in `search.rs`** `search_filtered_by_kind`: fixture store with a `Function` and a `Class` both named `Parser*` → `search_nodes_filtered("Parser", Some("Class"), 10)` returns only the class; `None` returns both.
- [ ] **Step 2: Failing tests in `registry.rs`**:
  - `select_repos_alias_beats_folder`: entries `{path: .../billing, alias: None}`, `{path: .../x, alias: "billing"}` → `["billing"]` selects only the second, nothing ambiguous.
  - `select_repos_folder_name_matches_all`: two entries both with folder `api` → both selected, `ambiguous == ["api"]`.
  - `select_repos_unknown_reported`: `["nope"]` → `unknown == ["nope"]`.
  - `merges_by_local_rank_then_registry_order`: two indexed temp repos (build stores with `SqliteGraphStore::open` + insert two matching nodes each, then refresh FTS the way existing search tests do) → results order repo0#0, repo1#0, repo0#1, repo1#1; `repo` fields set.
  - `skips_missing_and_unopenable_repos`: third entry without `graph.db`, fourth whose `graph.db` has `metadata.schema_version = 9` → `repos_searched` lists only the two good ones; status `ok`.
  - `max_results_caps_and_reports_total`: `max_results: 1` → 1 result, `total` 4, `truncated: true`, summary ends with `, showing 1 of 4`.
  - `echoed_names_are_bounded`: 25 unknown names, one 300 chars long → `unknown.len() == 20`, `unknown_total == 25`, `unknown_truncated == true`, no entry longer than 256 chars.
- [ ] **Step 3:** `cargo test -p codegraph-graph search_filtered_by_kind` and `cargo test -p codegraph-mcp-tools registry` → FAIL.
- [ ] **Step 4: Implement** per Interfaces.
- [ ] **Step 5:** same commands → PASS; also `cargo test -p codegraph-graph` (search regressions).
- [ ] **Step 6: Commit** `feat(registry): cross-repo FTS search with kind filter`.

### Task 3: MCP/CLI tools `list_repos` and `cross_repo_search` + docs

**Files:**
- Modify: `crates/codegraph-mcp-tools/src/graph_tool_schemas.rs` (two schemas)
- Modify: `crates/codegraph-mcp-tools/src/graph_tool_executor.rs` (dispatch arms, `UNCACHED_TOOLS`)
- Modify: `crates/codegraph-mcp-server/src/official_server.rs` (two `#[tool]` methods + request structs)
- Modify: `crates/codegraph-mcp-server/src/prompts/*.md` only if they enumerate tools; `CLAUDE.md` tool count; `PLANO.md` Fase 5; `docs/parity/mcp-inventory.md` (move both tools to "com equivalente", note `serve --multi-repo` deferred)

**Interfaces:**
- Consumes: `Registry::load`, `Registry::list`, `cross_repo_search`, `CrossRepoParams` (Tasks 1–2).
- Produces: tool `list_repos` (no params) → `{"status":"ok","summary":"<n> registered repository(ies)","repos":[RepoEntry…]}`; tool `cross_repo_search` params `query` (required string), `kind` (string), `limit` (int ≥1, default 20), `max_results` (int ≥1, default 50), `repos` (array of strings). Both wrapped like other tools (`{"tool": ..., "parameters": ..., "result": ...}`).

- [ ] **Step 1: Failing executor tests** in `graph_tool_executor.rs` tests:
  - `list_repos_reads_registry_each_call`: `CRG_HOME` temp; execute `list_repos` → 0 repos; register one via `Registry`; execute again → 1 repo (proves no caching).
  - `cross_repo_search_rejects_zero_limit`: `limit: 0` → `Err`.
  - Extend the existing tool-name list test to include both names.
- [ ] **Step 2:** `cargo test -p codegraph-mcp-tools` → FAIL.
- [ ] **Step 3: Implement** schemas (descriptions adapted from CRG `main.py` docstrings of `list_repos_tool`/`cross_repo_search_tool`), dispatch arms, add both names to `UNCACHED_TOOLS` (update its doc comment: also tools reading the registry).
- [ ] **Step 4:** `cargo test -p codegraph-mcp-tools` → PASS.
- [ ] **Step 5: Add `#[tool]` methods** in `official_server.rs`; `cargo test -p codegraph-mcp-server every_graph_tool_is_exposed_over_mcp` → PASS.
- [ ] **Step 6: Smoke:** `CRG_HOME=$(mktemp -d) cargo run -q -p codegraph-mcp-server --bin codegraph -- register . --alias self && … tool run cross_repo_search --params '{"query":"GraphQuery","kind":"Class"}'` → `repos_searched == ["self"]`, ≥1 result with `"repo":"self"`.
- [ ] **Step 7: Docs** as listed in Files; `PLANO.md` Fase 5 multi-repo bullet ✅ with commit range and "fica para depois: `serve --multi-repo`/`repo_root` por chamada, `set_data_dir`/`--data-dir` no `register`".
- [ ] **Step 8:** `cargo check --workspace --all-targets --all-features` clean; `cargo fmt --all --check`.
- [ ] **Step 9: Commit** `feat(mcp): list_repos and cross_repo_search tools`.
