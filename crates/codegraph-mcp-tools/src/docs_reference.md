# LLM-OPTIMIZED REFERENCE: codegraph

Agents: fetch one section at a time with get_docs_section(section_name="..."). Do not load the whole file.

<section name="usage">
Install: cargo install --path crates/codegraph-mcp-server --bin codegraph --all-features, or install.sh for a prebuilt binary. Then codegraph init . (choose hooks, merge agent instructions, index) or codegraph build . to index only.
First call in any task: get_minimal_context(base_ref="HEAD"). Compact: risk_score, risk_signals, changed nodes, impact counts. Empty result with no graph: run codegraph build . (or build_or_update_graph over MCP) first.
Resolve a symbol with find_nodes_by_name(name="X"), then pass the node_id to query_graph, traverse_graph, get_reverse_dependencies or trace_call_chain. No LLM and no embeddings are involved; every answer is deterministic graph data.
search_nodes is FTS5 keyword search (stems, camelCase), not semantic search.
Prefer a targeted query_graph call over a broad listing tool. Pass detail_level="minimal" where a tool offers it.
Budget: about five tool calls per task. Source snippets from get_review_context stand in for file reads.
The same tools run without MCP: codegraph tool run <name> --params '<json>'; codegraph tool list prints every schema; codegraph tool instructions prints the agent guidance.
</section>

<section name="review-delta">
1. get_minimal_context(base_ref="HEAD"); codegraph update (or build) if the graph is missing or stale.
2. detect_changes(base_ref="HEAD") for the nodes the git diff touches, each with risk_score, risk_signals and review_priorities. include_churn (default true) adds git history.
3. get_review_context(base_ref="HEAD") when you need source snippets, impact and tests. Pass max_nodes and max_snippet_lines to keep it small.
4. query_graph(pattern="tests_for", name="<function>") for each untested high-risk function.
5. get_affected_flows(base_ref="HEAD") for the execution flows the change reaches.
Report summary, risk, issues, blast radius, recommendations.
</section>

<section name="review-pr">
1. get_minimal_context(base_ref="main"); codegraph update if not ready.
2. detect_changes(base_ref="main"); get_affected_flows(base_ref="main") when you need flow steps.
3. query_graph with callers_of and tests_for for high-risk functions; get_impact_radius(files=[...]) for the blast radius.
Report a structured review with a blast-radius table and risk scores. Do not include whole files unless asked.
CI: codegraph pr-report writes a markdown risk report (exit 0 ok, 1 analysis failed, 3 risk gate hit); see docs/GITHUB_ACTION.md.
</section>

<section name="commands">
MCP tools (32): find_nodes_by_name, search_nodes, query_graph, list_graph_stats, find_large_functions, traverse_graph, get_transitive_dependencies, get_reverse_dependencies, trace_call_chain, detect_circular_dependencies, calculate_coupling_metrics, get_impact_radius, detect_changes, get_review_context, get_minimal_context, list_flows, get_flow, get_affected_flows, list_communities, get_community, get_architecture_overview, get_hub_nodes, get_bridge_nodes, get_knowledge_gaps, get_surprising_connections, get_suggested_questions, find_complexity_hotspots, list_repos, cross_repo_search, generate_wiki, get_wiki_page, get_docs_section. build_or_update_graph exists only over MCP (it runs codegraph update in a child process).
query_graph patterns: callers_of, callees_of, imports_of, importers_of, tests_for, inheritors_of. Target by node_id or name.
get_knowledge_gaps reports isolated nodes, untested hotspots, thin communities and import_cycles.
generate_wiki writes one page per community plus index.md under .code-review-graph/wiki/; get_wiki_page(community_name=...) reads one back (max_chars default 20000, cap 80000).
CLI: codegraph {init, doctor, register, unregister, repos, uninstall, tool, hooks, start, db-check, build, update, graph-status, detect-changes, pr-report, visualize, wiki, impact, query, search, stop, status, index, estimate, config, daemon}. Run codegraph <command> --help for flags.
Exit codes: 0 ok; 1 error (as doctor with a failed check, or a tool error); 3 pr-report risk gate hit. tool run exits 1 and prints {"error": {...}} on failure.
Result bounds: lists are capped and defaults are small. Pass the tool's cap parameter to widen it: limit (find_nodes_by_name, search_nodes, find_large_functions, list_flows, cross_repo_search); max_nodes (traverse_graph, get_impact_radius, get_review_context); max_members (list_communities, get_community); max_flows (get_affected_flows); max_steps (get_flow); top_n (get_hub_nodes, get_bridge_nodes, get_surprising_connections); max_per_category (get_knowledge_gaps); max_chars (get_wiki_page). Truncation is reported in the summary and the total fields.
Visualization and exports: codegraph visualize . [--serve] writes graph.html under .code-review-graph/; --format json|graphml|cypher|obsidian exports instead.
</section>

<section name="legal">
Dual licensed MIT OR Apache-2.0 (LICENSE-MIT, LICENSE-APACHE). Indexing and review run locally; no telemetry, no LLM, no embedding provider and no network access. Database: .code-review-graph/graph.db (SQLite, code-review-graph v15 schema, readable by code-review-graph itself). The visualization bundles D3 (ISC) and the HTML template (MIT); notices in crates/codegraph-mcp-server/assets/visualize/.
</section>

<section name="watch">
codegraph start stdio --watch serves MCP and re-indexes changed files as you save them.
codegraph daemon manages the background watcher for automatic re-indexing; codegraph daemon --help lists start, stop and status.
codegraph hooks install adds project-local harness hooks (Claude, Codex or both) that put graph guidance beside search and read; user-level settings are never touched.
codegraph hooks git install adds an opt-in marked post-commit block that runs codegraph update --skip-flows in the background; nothing is installed unless you run it.
codegraph uninstall . removes the hooks, instruction blocks, skills and MCP entries (--purge-index also deletes the graph).
</section>

<section name="languages">
Tree-sitter AST extraction: Rust, TypeScript, TSX, JavaScript, JSX, Python, Go, Java, C, C++, Swift, C#, Ruby, PHP, Kotlin, Dart.
Imports resolve per language: relative and package imports for TS/JS and Python, Cargo crates for Rust, Go packages via go.mod, Java and Kotlin packages, C/C++ includes, C# namespaces, Swift modules, Ruby require_relative, PHP use and composer.json PSR-4, Dart package: URIs.
Optional LSP enrichment with --index-tier balanced|full: rust-analyzer (Rust), typescript-language-server (TS, JS), pyright-langserver (Python), gopls (Go), jdtls (Java), clangd (C, C++). The default tier, fast, needs no external tool.
Full matrix: docs/SUPPORTED_LANGUAGES.md.
</section>

<section name="troubleshooting">
Locked database: SQLite runs in WAL mode (many readers, one writer). Writers hold an exclusive flock on .code-review-graph/write.lock, shared with code-review-graph, so codegraph start keeps serving while codegraph index runs.
Health check: codegraph doctor . (read-only; exit 1 on any failed check) covers the binary, graph database, hooks, skills and MCP entries. codegraph db-check opens the store and prints counts; codegraph graph-status shows counts, languages and the last build.
Stale graph: codegraph update re-indexes changed files; codegraph build . does a full rebuild when nodes are missing.
Missing nodes: check the languages section and your ignore patterns. Language extraction runs in tiers: --index-tier fast (default), balanced, full.
Flows or communities missing: they are built by the post-process; --skip-flows, --skip-postprocess or CODEGRAPH_POSTPROCESS=none skip it and keep the old rows. Run codegraph build . without them to rebuild.
rust-analyzer errors on balanced or full: install the component in that project with rustup component add rust-analyzer, or set CODEGRAPH_ANALYZERS=0.
Wrong schema: opening a database with another schema_version is an error; rebuild with codegraph build .
</section>

Agents: for any question about codegraph usage, commands or workflows, call get_docs_section with the section name and answer from that section plus the current graph state only.
