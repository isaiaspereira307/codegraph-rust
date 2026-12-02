# Contributing to CodeGraph

Thanks for helping improve CodeGraph. This repo is a Rust workspace with multiple crates under `crates/`, and a single SQLite database per project at `.code-review-graph/graph.db`.

## Quick start

1. Install Rust (via `rustup`) and any platform prerequisites (the README has the install options).
2. Build and run a fast hygiene pass:

```bash
cargo check --workspace
```

3. Run tests (start with the crate you touched):

```bash
cargo test -p codegraph-mcp
```

4. Format before you send a PR:

```bash
cargo fmt
```

## What to change where

### Indexing pipeline

- Orchestration and analyzer phases: `crates/codegraph-mcp/src/indexer.rs`
- Analyzer implementations: `crates/codegraph-mcp/src/analyzers/`
- Parser and AST extraction: `crates/codegraph-parser/src/`

### Graph store and schema

- SQLite schema (v15, same as `code-review-graph`): `crates/codegraph-graph/src/sqlite_store/`
- Graph queries over petgraph: `crates/codegraph-graph/src/graph_query/`
- Analysis (flows, communities, insights): `crates/codegraph-graph/src/analysis/`

### MCP tools and CLI

- Tool schemas and executor: `crates/codegraph-mcp-tools/src/`
- MCP server: `crates/codegraph-mcp-server/src/official_server.rs`
- CLI entrypoint: `crates/codegraph-mcp-server/src/bin/codegraph.rs`

## Adding a new language

CodeGraph language support typically requires three layers:

1. **Core language enum**: add or confirm the language exists in `crates/codegraph-core/src/types.rs`
2. **Tree-sitter registration**: add the grammar dependency and register extensions in `crates/codegraph-parser/src/language.rs`
3. **Extraction**: implement node/edge extraction for the new language in the parser pipeline (follow the existing extractor patterns in `crates/codegraph-parser/src/`)

After you add a language:

- Update `docs/SUPPORTED_LANGUAGES.md`
- Add or update tests that validate language registration and basic parsing

## Adding an analyzer

Analyzers run during `codegraph index` to enrich the initial AST graph.

Guidelines:

- Prefer small, composable analyzers that add clearly attributable nodes/edges.
- Ensure analyzer output is deterministic and scoped by `project_id`.
- Emit provenance metadata (analyzer name, confidence) so later tools can explain where facts came from.

If your analyzer depends on external tools (e.g. language servers), add the tool requirement in:

- `crates/codegraph-mcp/src/analyzers/mod.rs`

## Schema changes (SQLite)

The schema must stay identical to `code-review-graph` v15 and lives in
`crates/codegraph-graph/src/sqlite_store/` (including `schema_v15.sql`). If you change it:

- Run `cargo test -p codegraph-graph`; `schema_v15.sql` must stay byte-identical to code-review-graph's.
- Update the storage documentation in `docs/architecture/storage-sqlite.md`.
- Increment any version marker that forces a rebuild (`GRAPH_SHAPE_VERSION` in
  `crates/codegraph-mcp/src/indexer.rs`) only when the graph shape itself changes.

## Documentation updates

If your change affects language support, storage, or tool behavior, update:

- `docs/SUPPORTED_LANGUAGES.md`
- `docs/architecture/` (storage, indexing tiers)
- `README.md` for user-facing behavior changes

## Cutting a release

1. Bump `[workspace.package] version` in `Cargo.toml` (and refresh `Cargo.lock`), and move the
   `Unreleased` entries in `CHANGELOG.md` under the new version.
2. Dry run first: run the `Release` workflow through `workflow_dispatch` (leave `publish` off). It
   builds the four targets (Linux and macOS, x86_64 and aarch64) without publishing.
3. Tag `vX.Y.Z` matching the version exactly (the workflow fails if `codegraph --version` differs)
   and push the tag. A tag containing `-` is treated as a prerelease and does not update Homebrew.
4. Repository settings: secret `HOMEBREW_TAP_TOKEN` (write access to
   `isaiaspereira307/homebrew-codegraph`; without it the Homebrew job is skipped) and, optionally,
   the variable `CODEGRAPH_DOGFOOD=true` to run the PR review Action on this repository.

Note: `.github/workflows/release-please.yml` also runs on every push to `main` (release-type
`rust`, package `codegraph`, `skip-github-release: true`) and only opens version-bump/changelog PRs.
Tags and GitHub Releases are created only by pushing a `v*` tag; merge a release-please PR only if
you want it to bump the version, and never let the two disagree, since the release workflow requires
`codegraph --version` to equal the tag.

## PR checklist

- `cargo test` passes for touched crates
- `cargo fmt` clean
- No new secrets committed
- Docs updated for user-facing behavior changes
