# CodeGraph

CodeGraph turns a repository into a local knowledge graph of its code (files, functions, classes,
calls, imports, tests) and lets AI coding agents ask it structural questions: who calls this,
what depends on it, what does this diff put at risk, which tests cover it. The answers are
deterministic and come from one SQLite file in your project.

It is a single Rust binary, `codegraph`. No model provider, no API key, no database server, no
network access. It works with **Claude Code**, **Codex** and **OpenCode**, through the
command line or as an MCP server.

CodeGraph is a Rust port of [code-review-graph](https://github.com/tirth8205/code-review-graph):
it uses the same graph schema (v15) but keeps its own index in `.codegraph/graph.db`, so the two
tools never touch each other's files.

## Why

Agents spend most of their tokens reading whole files to answer questions about structure. A
graph answers those exactly and cheaply. Measured on this repository for a 3-commit change:
reading the touched files costs about 376 KB of context, `get_review_context` about 47 KB and
`get_minimal_context` about 4 KB.

## Install in two steps

### 1. Install the binary

**From source** (works today; needs a [Rust toolchain](https://rustup.rs), 1.95 or newer):

```bash
git clone https://github.com/isaiaspereira307/codegraph-rust
cd codegraph-rust
./install-codegraph.sh      # runs: cargo install --path crates/codegraph-mcp-server --bin codegraph --all-features --force
codegraph --version
```

The binary lands in `~/.cargo/bin` (put it on your `PATH`). It does not link OpenSSL.

**Prebuilt binaries and Homebrew** are wired up but **not available yet**: they need the first
GitHub release, and no `v*` tag has been published. Once it is, these will work (Linux and macOS,
x86_64 and aarch64; Windows is not supported yet):

```bash
# checksum-verified installer, to ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/isaiaspereira307/codegraph-rust/main/install.sh | sh
# or Homebrew
brew install isaiaspereira307/codegraph/codegraph
```

`install.sh` reads `CODEGRAPH_VERSION`, `CODEGRAPH_INSTALL_DIR` and `CODEGRAPH_RELEASE_BASE_URL`
(`bash install.sh --help`). Release archives come with `.sha256` files and `SHA256SUMS`; Linux
builds need glibc 2.35 or newer.

### 2. Set up your project

From the root of the project you want to index:

```bash
codegraph init . --agent claude      # or: codex | opencode | all, or a list: --agent claude,opencode
```

`init` writes the project-local setup for the agents you chose (next section), adds a short
CodeGraph block to `AGENTS.md` and `CLAUDE.md`, then builds the graph. Agent setup stays in the
project: nothing is written to `~/.claude`, `~/.codex` or `~/.config/opencode`. Without `--agent`, it asks
interactively. Run `codegraph doctor .` afterwards to check everything.

| Flag | Effect |
|---|---|
| `--agent claude,codex,opencode,all,none` | Which agents to set up; comma-separated or repeated. `none` only writes the instruction blocks. |
| `--mcp` | Also register the MCP server for Claude Code and Codex (OpenCode always gets it). |
| `--no-index` | Set up only; skip building the graph (`codegraph build .` later). |
| `--index-tier fast\|balanced\|full` | How much analysis the first build does (see [Languages and tiers](#languages-and-indexing-tiers)). |
| `--hooks claude\|codex\|both\|none` | Older spelling of `--agent`, kept working: `both` means `claude,codex`. Cannot be combined with `--agent`. |

`init` is repeatable: running it again updates the managed blocks and leaves the rest of each
file alone. `codegraph uninstall .` removes exactly what it added (`--agent` limits it to some
agents, `--dry-run` lists the changes, `--purge-index` also deletes the graph).

## Agent setup

All three agents can use CodeGraph two ways: by running `codegraph tool run ...` in their shell
(the instruction block tells them how), or through the MCP server `codegraph start stdio`, which
exposes the same tools natively.

### Claude Code

`codegraph init . --agent claude` writes:

- `.claude/settings.json`: `SessionStart`/`SubagentStart` hooks that run `codegraph hooks emit`
  to remind the agent the graph exists (other settings in the file are kept);
- `CLAUDE.md`: the CodeGraph instruction block, between `<!-- codegraph:begin -->` and
  `<!-- codegraph:end -->`;
- `.claude/skills/review-changes`, `review-delta`, `review-pr`: review skills that use the graph;
- with `--mcp`, `.mcp.json`: a `codegraph` server entry.

Manual equivalent of the MCP part, from the project root:

```bash
claude mcp add --scope project codegraph -- codegraph start stdio
```

or add it to `.mcp.json` yourself:

```json
{ "mcpServers": { "codegraph": { "command": "codegraph", "args": ["start", "stdio"] } } }
```

**Check it works:** `claude mcp list` shows `codegraph`; a server from `.mcp.json` stays
"Pending approval" until you start `claude` in the project and approve it. In a session, `/mcp`
lists its tools. Then ask something structural, for example "who calls `parse_config`?", and
the agent should answer from `find_nodes_by_name` / `get_reverse_dependencies`.

### Codex

`codegraph init . --agent codex` writes:

- `.codex/hooks.json`: the same session hooks (reused if `.codex/config.toml` already has them
  inline);
- `AGENTS.md`: the CodeGraph instruction block (shared with OpenCode);
- with `--mcp`, `.codex/config.toml`: a `[mcp_servers.codegraph]` table between
  `# >>> codegraph mcp >>>` markers, so your comments in that file survive.

Codex only reads a project's `.codex/config.toml` when the project is trusted. Manual equivalent
of the MCP part:

```bash
codex mcp add codegraph -- codegraph start stdio      # writes ~/.codex/config.toml (all projects)
```

or, in `~/.codex/config.toml` or a trusted project's `.codex/config.toml`:

```toml
[mcp_servers.codegraph]
command = "codegraph"
args = ["start", "stdio"]
```

**Check it works:** `codex mcp list` shows `codegraph`; inside the `codex` TUI, `/mcp` lists the
active servers. Ask a structural question as above.

### OpenCode

OpenCode has no hook CodeGraph can use, so `codegraph init . --agent opencode` wires it through
MCP (no `--mcp` needed) and instructions:

- `opencode.json`: a `codegraph` server under `mcp.servers`. If the project already has
  `opencode.json` or `opencode.jsonc`, the entry is added to that file in place: comments,
  trailing commas, key order and your other servers are kept. An existing `codegraph` server
  (yours) is never changed;
- `AGENTS.md`: the CodeGraph instruction block (shared with Codex; OpenCode reads `AGENTS.md`).

The entry follows OpenCode's current config schema (`mcp.servers.<name>`, a local server with
`command` as an array):

```json
{
  "mcp": {
    "servers": {
      "codegraph": { "type": "local", "command": ["codegraph", "start", "stdio"] }
    }
  }
}
```

Manual equivalent, from the project root (writes the project config):

```bash
opencode mcp add codegraph -- codegraph start stdio
```

**Check it works:** `opencode mcp list` should show `codegraph  connected`. OpenCode names MCP
tools `<server>_<tool>`, so the agent sees `codegraph_find_nodes_by_name` and so on.

## First use

```bash
codegraph doctor .                   # binary, graph, hooks, skills, MCP/OpenCode entries; exit 1 on a failure
codegraph graph-status               # node/edge counts, languages, last build
codegraph search "parse config"      # full-text search over node names
codegraph tool run find_nodes_by_name --params '{"name": "parse_config"}'
codegraph detect-changes             # graph nodes touched by your uncommitted git diff
codegraph pr-report --base origin/main   # risk-scored markdown review of a branch
```

Keeping the graph fresh:

```bash
codegraph update .                   # re-index changed files only
codegraph build .                    # full rebuild
codegraph hooks git install          # opt-in post-commit hook that runs `codegraph update`
codegraph start stdio --watch        # MCP server that also re-indexes on file changes
```

## How it works

1. **Parse.** `codegraph build` walks the project, parses each supported file with tree-sitter
   and extracts nodes (files, modules, classes, functions, tests) and edges (calls, imports,
   inheritance, containment, test coverage).
2. **Store.** Everything goes into `.codegraph/graph.db`, a SQLite database in
   code-review-graph's v15 schema. `codegraph update` re-parses only files that changed.
3. **Analyse.** After each build, a post-process traces execution flows from entry points and
   groups the code into communities (Leiden), which power architecture, flow and review tools.
4. **Serve.** The same graph tools run from the CLI (`codegraph tool run`) or over MCP
   (`codegraph start stdio`). They read an in-memory snapshot of the database that reloads
   when the file changes, and their results are deterministic: same graph, same answer.

## Tools

`codegraph tool list` is the authoritative list; each tool runs as
`codegraph tool run <name> --params '<json>'` or over MCP.

| Area | Tools |
|---|---|
| Lookup | `find_nodes_by_name`, `search_nodes`, `query_graph`, `list_graph_stats` |
| Traversal | `get_transitive_dependencies`, `get_reverse_dependencies`, `traverse_graph`, `trace_call_chain`, `detect_circular_dependencies`, `calculate_coupling_metrics` |
| Review | `get_impact_radius`, `detect_changes`, `get_review_context`, `get_minimal_context` (with `risk_score`, `risk_signals`, `review_priorities`, optional churn) |
| Flows | `list_flows`, `get_flow`, `get_affected_flows` |
| Communities | `list_communities`, `get_community`, `get_architecture_overview` |
| Insights | `get_hub_nodes`, `get_bridge_nodes`, `get_knowledge_gaps`, `get_surprising_connections`, `get_suggested_questions`, `find_complexity_hotspots`, `find_large_functions` |
| Multi-repo | `list_repos`, `cross_repo_search` |
| Docs | `generate_wiki`, `get_wiki_page`, `get_docs_section` |
| Refactoring | `refactor` (dead code, suggestions, rename preview), `apply_refactor` |

`build_or_update_graph` is also exposed over MCP. CLI shortcuts: `impact --files <path>`
(transitive dependents), `query`, `search`, `detect-changes`, `refactor`, `wiki`. For several
repositories: `codegraph register <path> --alias <name>`, `codegraph unregister <path|alias>`,
`codegraph repos`.

## Visualizing the graph

`codegraph visualize` writes an interactive page (a port of code-review-graph's `visualize`) to
`.codegraph/graph.html`. It is a CLI command only; there is no MCP tool.

```bash
codegraph visualize . --serve           # serves http://localhost:8765/graph.html
codegraph visualize . --seed-changed    # only the neighbourhood of files changed against HEAD~1
codegraph visualize . --format graphml  # also json, cypher, obsidian
codegraph visualize . -o /tmp/graph.html
```

Other seeds: `--seed-symbol X` (repeatable), `--seed-file <glob>`, `--seed-flow <name|id>`,
`--path-from A --path-to B`, sized by `--depth`, `--render-depth` and `--max-nodes`. The page
works offline (it ships `d3.v7.min.js` next to itself). Parity notes:
[docs/parity/visualize.md](docs/parity/visualize.md).

## GitHub Action

A composite Action posts a sticky, risk-scored review comment on pull requests. It downloads a
released binary with `install.sh`, so it **cannot run until the first release is published**.

```yaml
name: PR Review
on: pull_request
permissions:
  contents: read
  pull-requests: write
jobs:
  review:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: isaiaspereira307/codegraph-rust@main
        with:
          github-token: ${{ secrets.GITHUB_TOKEN }}
          fail-on-risk: none   # or high / critical to fail the job
```

Inputs, fork-PR behaviour and limits: [docs/GITHUB_ACTION.md](docs/GITHUB_ACTION.md). The same
report runs locally with `codegraph pr-report --base origin/main`.

## Storage

One SQLite file per repository, `.codegraph/graph.db`, in WAL mode: many readers, one writer.
Writers lock `.codegraph/write.lock`, so a running MCP server keeps answering during a rebuild.
The multi-repo registry is `$CODEGRAPH_HOME/registry.json`, else `~/.codegraph/registry.json`.

Releases up to 1.0.0 kept the index in `.code-review-graph/`; that directory is no longer read.
Run `codegraph build .` once (`codegraph doctor` points it out). Details and kind mappings:
[docs/architecture/storage-sqlite.md](docs/architecture/storage-sqlite.md).

## Languages and indexing tiers

Tree-sitter extraction for Rust, TypeScript/JavaScript, Python, Go, Java, C/C++, Swift, C#, Ruby
and PHP; see [docs/SUPPORTED_LANGUAGES.md](docs/SUPPORTED_LANGUAGES.md). Graph parity with
code-review-graph is measured per language in [docs/parity/](docs/parity/).

`--index-tier fast|balanced|full` (on `init` and `index`) controls extra analysis: `fast`
(default) is core AST edges; `balanced` and `full` add build context and language-server
enrichment and need those language servers installed. Details:
[docs/architecture/indexing-analyzers.md](docs/architecture/indexing-analyzers.md).

## Configuration

Most users need none. Settings come from `./.codegraph.toml`, then `~/.codegraph/config.toml`,
overridden by `.env` and `CODEGRAPH_*` environment variables (see `.env.example` and
`config/example.toml`). `CODEGRAPH_POSTPROCESS=full|minimal|none` controls flow and community
analysis after a build.

## Development

```bash
cargo check --workspace
cargo test --workspace      # bare `cargo test` only covers codegraph-core
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all
```

[CLAUDE.md](CLAUDE.md) describes the architecture; [CONTRIBUTING.md](CONTRIBUTING.md) says what to
change where, including how to cut a release. Some guides under `docs/` still describe the
previous product; [docs/README.md](docs/README.md) says which.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
