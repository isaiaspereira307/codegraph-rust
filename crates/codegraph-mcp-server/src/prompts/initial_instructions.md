# CodeGraph Usage Guide

CodeGraph serves the code graph of an indexed project. Its tools return deterministic
graph data (node IDs, names, kinds, file locations) instead of file contents, so they
answer structural questions without reading whole files. No language model runs on
the server side.

## Workflow

1. Call `find_nodes_by_name` with a symbol name or fragment to get its `node_id`.
2. Pass that `node_id` to the traversal and metric tools below.
3. Read only the file:line locations the results point to.

## Tool Selection

| Question | Tool |
|----------|------|
| "Where is X defined?" | `find_nodes_by_name` |
| "If I change X, what breaks?" | `get_reverse_dependencies` |
| "What does X need?" | `get_transitive_dependencies` |
| "What does this function end up calling?" | `trace_call_chain` |
| "Are there dependency cycles?" | `detect_circular_dependencies` |
| "How coupled is X?" | `calculate_coupling_metrics` |
| "What are the central components?" | `get_hub_nodes` |
| "Which nodes are chokepoints between regions?" | `get_bridge_nodes` |
| "Where are the weak spots (untested hotspots, import cycles)?" | `get_knowledge_gaps` |
| "Which dependencies are unexpected?" | `get_surprising_connections` |
| "What should a reviewer ask about this codebase?" | `get_suggested_questions` |
| "Which execution flows exist, and which matter most?" | `list_flows`, `get_flow` |
| "Which flows does this change reach?" | `get_affected_flows` |
| "How is the code clustered?" | `list_communities`, `get_community` |
| "How coupled are the modules?" | `get_architecture_overview` |
| "Write a markdown wiki of the code clusters" | `generate_wiki` |
| "Read the wiki page of one code cluster" | `get_wiki_page` |
| "Which codegraph commands or workflow apply?" | `get_docs_section` |
| "Which repositories are registered, and where does a symbol appear across them?" | `list_repos`, `cross_repo_search` |
| "Where should review focus?" | `find_complexity_hotspots` |

`edge_type` selects the relationship to follow: `Calls`, `Imports`, `Uses`,
`Extends`, `Implements` or `References`. Depth parameters are clamped server-side.

## Notes

- The index can lag behind uncommitted edits; verify against current source before
  changing code.
- An empty result for a fresh project usually means it has not been indexed yet
  (`codegraph index <path>`), or that `CODEGRAPH_PROJECT_ID` does not match the
  indexed project.
