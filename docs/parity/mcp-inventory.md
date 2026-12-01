# Inventário de ferramentas MCP: CRG × Rust

Critério do P1 (`docs/superpowers/plans/2026-11-25-p1-paridade-e-qualidade.md`): comparar as
ferramentas MCP do Rust com as 30 do CRG (total recontado em 2026-12-01; o "31" original estava errado, e eram "21 de 30" com equivalente) e documentar as ausências. Medido em 2026-11-27 contra o
CRG `bbdda4b` (`code_review_graph/main.py`, funções `*_tool`) e o Rust `397fd24`
(`graph_tool_schemas.rs` + `build_or_update_graph` em `official_server.rs`).

Reprodução:

```bash
git -C ../code-review-graph show bbdda4b:code_review_graph/main.py \
  | grep -oE '^(async )?def [a-z_]+_tool' | sed 's/.*def //' | sort
codegraph tool list   # 32 ferramentas do executor; build_or_update_graph só no MCP
```

## Com equivalente (28 de 30)

| CRG | Rust | Nota |
|---|---|---|
| `build_or_update_graph_tool` | `build_or_update_graph` | roda `codegraph update` em processo filho |
| `detect_changes_tool` | `detect_changes` | |
| `get_impact_radius_tool` | `get_impact_radius` | segue `INHERITS`/`IMPLEMENTS` em texto (o CRG não) |
| `get_review_context_tool` | `get_review_context` | |
| `get_minimal_context_tool` | `get_minimal_context` | |
| `query_graph_tool` | `query_graph` | padrão extra `inheritors_of` resolvido por nome |
| `traverse_graph_tool` | `traverse_graph` | |
| `list_graph_stats_tool` | `list_graph_stats` | |
| `semantic_search_nodes_tool` | `search_nodes` | FTS5, sem embeddings |
| `find_large_functions_tool` | `find_large_functions` | |
| `list_flows_tool` | `list_flows` | |
| `get_flow_tool` | `get_flow` | |
| `get_affected_flows_tool` | `get_affected_flows` | |
| `list_communities_tool` | `list_communities` | Leiden próprio; ARI registrado, não igual ao igraph |
| `get_community_tool` | `get_community` | |
| `get_architecture_overview_tool` | `get_architecture_overview` | |
| `get_hub_nodes_tool` | `get_hub_nodes` | |
| `get_bridge_nodes_tool` | `get_bridge_nodes` | |
| `get_knowledge_gaps_tool` | `get_knowledge_gaps` | |
| `get_surprising_connections_tool` | `get_surprising_connections` | |
| `get_suggested_questions_tool` | `get_suggested_questions` | |
| `list_repos_tool` | `list_repos` | relê o registro a cada chamada; sem cache |
| `cross_repo_search_tool` | `cross_repo_search` | `serve --multi-repo` e `repo_root` por chamada ficam para depois: o servidor Rust atende só o cwd |
| `generate_wiki_tool` | `generate_wiki` | escreve `.code-review-graph/wiki`; sem cache |
| `get_wiki_page_tool` | `get_wiki_page` | lê a mesma pasta; sem cache; paridade em `docs/parity/wiki.md` |
| `get_docs_section_tool` | `get_docs_section` | referência embutida reescrita para o `codegraph`, sem a seção `embeddings`; sem cache |
| `refactor_tool` | `refactor` | modos `dead_code`/`suggest`/`rename`; paridade em `docs/parity/refactor.md` |
| `apply_refactor_tool` | `apply_refactor` | dry-run, TTL de 600 s, cortes de `max_diff_files`; paridade em `docs/parity/refactor.md` |

## Ausentes (2 de 30)

| CRG | Motivo | Onde fica |
|---|---|---|
| `embed_graph_tool` | embeddings removidos por desenho (Fase 0) | fora do escopo (decidido 2026-12-01) |
| `run_postprocess_tool` | o pós-processo roda no `finalize` de todo `build`/`update`; níveis por `--skip-flows`/`--skip-postprocess` ou `CODEGRAPH_POSTPROCESS` | sem plano: `build_or_update_graph` cobre |

Nota (2026-11-30): `visualize` não entra na contagem. No CRG ele é só um subcomando da CLI
(`code-review-graph visualize`), sem ferramenta MCP; o port (`codegraph visualize`, Fase 5) segue
igual, só CLI. Paridade em `docs/parity/visualize.md`.

## Só no Rust (7)

`find_nodes_by_name`, `get_transitive_dependencies`, `get_reverse_dependencies`,
`trace_call_chain`, `detect_circular_dependencies`, `calculate_coupling_metrics`,
`find_complexity_hotspots`: ferramentas do `codegraph-rust` original reimplementadas sobre o
SQLite na Fase 1.
