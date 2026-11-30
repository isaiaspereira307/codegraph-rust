# Fase 5 — Visualização (`codegraph visualize`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `codegraph visualize` gera a mesma página HTML interativa (D3) e os mesmos exports (JSON, GraphML, Cypher, Obsidian) que o `code-review-graph visualize`, lendo o `graph.db` v15.

**Architecture:** Os dados (payload, agregação, vizinhança e exports) ficam num módulo novo `codegraph-graph/src/visualize/`, que lê o SQLite e devolve `serde_json::Value` ou texto. A página fica em `codegraph-mcp-server`: os dois templates HTML e o D3 do CRG são copiados verbatim para `assets/visualize/` e embutidos com `include_str!`/`include_bytes!`. A correção é medida contra o próprio CRG rodando **sobre o mesmo `graph.db`**: um script Python gera arquivos golden com as funções do CRG e os testes Rust comparam com eles. Isso isola o port das diferenças de parser.

**Tech Stack:** Rust (rusqlite via `SqliteGraphStore`, `serde_json`, `petgraph` opcional, `globset` para `--seed-file`), clap, `std::net::TcpListener` para `--serve`. Python só no script de golden (CRG da fonte via `uv run --frozen --project ../code-review-graph`).

**Spec:** sem design doc (o usuário dispensou as perguntas em 2026-11-30). A referência de comportamento é o CRG v2.4.0:
`../code-review-graph/code_review_graph/visualization.py` (payload, agregação, HTML),
`neighbourhood.py` (vizinhança), `exports.py` (formatos), `cli.py:1626-1735,2146-2253,3358-3478` (flags,
validação, mensagens, `--serve`). Quando o plano diz "port de X", o comportamento de X é a especificação.

## Global Constraints

- Saída padrão em `<repo>/.code-review-graph/`: `graph.html`, `graph.json`, `graph.graphml`, `graph.cypher`, `obsidian/`; `--data-dir <dir>` troca o diretório (criado se faltar).
- Constantes: `DEFAULT_MAX_FULL_NODES = 3000`, `DEFAULT_MAX_FULL_EDGES = 9000`, `DEFAULT_DEPTH = 2`, `DEFAULT_RENDER_DEPTH = 1`, `DEFAULT_MAX_NODES = 1500`, `_MAX_PATH_VISITS = 2_000_000`, porta do `--serve` `8765`, só `127.0.0.1`.
- `STRUCTURAL_EDGE_KINDS = ["CONTAINS"]`: CONTAINS nunca conta como salto.
- Nomes passam por `codegraph_graph::analysis::sanitize_name` (já existe, porta de `_sanitize_name`).
- JSON embutido no HTML: substituir `</` por `<\/`. Substituir `__D3_SCRIPTS__` e `__SIDECAR_SCRIPT__` **antes** de `__GRAPH_DATA__` (um nó chamado `__D3_SCRIPTS__` não pode injetar markup).
- D3: `d3.v7.min.js` gravado ao lado do HTML; fallback CDN `https://d3js.org/d3.v7.min.js` com SRI `sha384-CjloA8y00+1SDAUkjs099PVfnY2KmDC2BZnws9kh8D/lX1s46w6EPhpXdqMfjK6i`.
- Arquivos copiados do CRG levam o aviso MIT (`assets/visualize/LICENSE-code-review-graph`) e o do D3 (ISC, `assets/visualize/LICENSE-d3`).
- Fora do escopo: `--format svg` (o CRG exige matplotlib; o Rust recusa com mensagem e exit 2), ferramenta MCP (o CRG não tem), multi-repo, wiki, refactor (planos próprios).
- Arquivos novos começam com duas linhas `// ABOUTME:`.
- Comparação com golden: valores JSON parseados (não bytes) e listas de nós/arestas canonizadas (nós por `qualified_name`; arestas por `(kind, source, target, line, id)`), exceto onde a task diz "bytes".

## Review Focus

1. **Grafo vazio ou só com arquivos** (banco recém-criado, `nodes` vazio): `visualize` gera página válida com `nodes: []`, sem pânico; agregação `community` sem comunidades cai em `file` no `auto`. Teste em Task 2 (`aggregate_empty_graph`).
2. **Nome de nó com `</script>`, aspas ou controle**: a página não fecha a tag nem quebra o JSON. Teste em Task 4 (`html_escapes_script_close_in_payload`).
3. **Seed que não casa nenhum nó / flags contraditórias** (`--seed-symbol nope`, `--mode community --seed-file x`, `--depth` sem seed): mensagem `visualize: …` e exit 2, nunca página vazia silenciosa. Teste em Task 5 (`visualize_rejects_*`).
4. **Banco sem `flows`/`communities` preenchidos** (`build --skip-postprocess`): payload com `flows: []`, `communities: []` e `community_id: null`, como o CRG faz no fallback. Teste em Task 1 (`payload_without_postprocess_tables_rows`).
5. **`--serve` com porta 8765 ocupada ou caminho `../`**: erro claro com a porta; o servidor só entrega arquivos do diretório de saída (requisição `/../graph.db` → 404). Teste em Task 5 (`serve_rejects_path_traversal`).

---

## File Structure

| Arquivo | Responsabilidade |
|---|---|
| `scripts/parity/visualize/crg_golden.py` | Roda as funções do CRG num `graph.db` e grava os goldens |
| `scripts/parity/visualize/compare_visualize.py` | Paridade num repo real: extrai `graphData` dos dois HTML e compara |
| `crates/codegraph-graph/tests/fixtures/visualize/graph.db` | Banco fixo (sonda python + rust, com flows e comunidades) |
| `crates/codegraph-graph/tests/fixtures/visualize/golden/*` | Saída do CRG sobre esse banco |
| `crates/codegraph-graph/src/visualize/mod.rs` | API pública, constantes, `VisualizeError` |
| `.../visualize/payload.rs` | `export_graph_data` (modo completo) |
| `.../visualize/names.rs` | Índice de nomes curtos e `_resolve_target` |
| `.../visualize/aggregate.rs` | `community`, `file`, `resolve_auto_mode` |
| `.../visualize/neighbourhood.rs` | `NeighbourhoodSpec`, resolução de seeds, saltos, caminho, orçamento |
| `.../visualize/formats.rs` | `export_json`, `export_graphml`, `export_cypher`, `export_obsidian` |
| `crates/codegraph-graph/tests/visualize_test.rs` | Testes contra os goldens |
| `crates/codegraph-mcp-server/assets/visualize/{full.html,aggregated.html,d3.v7.min.js,LICENSE-*}` | Cópia verbatim do CRG |
| `crates/codegraph-mcp-server/src/visualize.rs` | `render_html`, sidecar, `serve` |
| `crates/codegraph-mcp-server/src/bin/codegraph.rs` | Subcomando `Visualize` |
| `crates/codegraph-mcp-server/tests/visualize_cli.rs` | CLI ponta a ponta |

---

### Task 1: Fixture, goldens e payload completo

**Files:**
- Create: `scripts/parity/visualize/crg_golden.py`, `crates/codegraph-graph/tests/fixtures/visualize/graph.db`, `.../golden/full.json`, `crates/codegraph-graph/src/visualize/{mod.rs,payload.rs,names.rs}`, `crates/codegraph-graph/tests/visualize_test.rs`
- Modify: `crates/codegraph-graph/src/lib.rs` (`pub mod visualize;`)

**Interfaces:**
- Produces:
  - `pub async fn export_graph_data(query: &GraphQuery, spec: &NeighbourhoodSpec) -> Result<serde_json::Value, VisualizeError>` — nesta task só o ramo sem seed (`spec.is_active() == false`); Task 3 liga o ramo com seed.
  - `pub enum VisualizeError { SeedResolution(String), InvalidArgs(String), Store(anyhow::Error) }` (`thiserror`, `Display` = só a mensagem).
  - `pub struct NeighbourhoodSpec` com `Default` (inativo); campos definidos na Task 3.
  - Payload: `{nodes, edges, stats, flows, communities}`. Nó = `node_to_dict` (`graph.py:5886`, incluindo o bloco `YamlPath`/`JsonPath`) + `params`, `return_type`, `community_id`. Aresta = `edge_to_dict` (`graph.py:5989`). `stats` = `GraphStats` (`graph.py:497`). `flows` = `get_flows(limit=100)`, `communities` = `get_communities()` do CRG.
- Consumes: `GraphQuery::store()`, `analysis::sanitize_name`, as leituras já existentes de flows/comunidades (`graph_query/analysis_queries.rs`) — use-as se a forma bater com a do CRG, senão leia o SQLite direto.

- [ ] **Step 1: Gerar a fixture.** `codegraph build` sobre uma cópia de `scripts/parity/probes/python` mais `scripts/parity/probes/rust-imports` num diretório temporário (pós-processo `full`), copiar o `graph.db` (após `PRAGMA wal_checkpoint(TRUNCATE)`) para `tests/fixtures/visualize/graph.db`. Registrar o comando no cabeçalho de `crg_golden.py`. Conferir: `sqlite3 graph.db 'select count(*) from flows; select count(*) from communities; select count(*) from edges where target_qualified not like "%::%"'` — os três > 0 (alvos em texto exercitam `names.rs`).
- [ ] **Step 2: Escrever `crg_golden.py <graph.db> <out-dir>`** que abre o banco com `GraphStore` do CRG e grava `full.json = export_graph_data(store)` (`json.dumps(..., sort_keys=True, default=str)`). As tasks seguintes acrescentam saídas a este script. Rodar: `uv run --frozen --project ../code-review-graph python scripts/parity/visualize/crg_golden.py crates/codegraph-graph/tests/fixtures/visualize/graph.db crates/codegraph-graph/tests/fixtures/visualize/golden`. Esperado: `full.json` não vazio.
- [ ] **Step 3: Teste falhando** em `visualize_test.rs`:

```rust
#[tokio::test]
async fn full_payload_matches_crg() {
    let q = open_fixture(); // copia graph.db para tempdir e abre GraphQuery
    let got = export_graph_data(&q, &NeighbourhoodSpec::default()).await.unwrap();
    assert_eq!(canonical(got), canonical(golden("full.json")));
}

#[tokio::test]
async fn payload_without_postprocess_tables_rows() {
    let q = open_fixture_with_sql("delete from flows; delete from flow_memberships; delete from communities; update nodes set community_id = null;");
    let got = export_graph_data(&q, &NeighbourhoodSpec::default()).await.unwrap();
    assert_eq!(got["flows"], json!([]));
    assert_eq!(got["communities"], json!([]));
    assert!(got["nodes"].as_array().unwrap().iter().all(|n| n["community_id"].is_null()));
}
```

`canonical` ordena `nodes`/`edges` (ver Global Constraints) e as listas internas `members` das comunidades.
- [ ] **Step 4:** `cargo test -p codegraph-graph --test visualize_test` → FAIL (módulo inexistente).
- [ ] **Step 5: Implementar** `payload.rs` (port de `export_graph_data` sem seed, `visualization.py:463-570`) e `names.rs` (port de `_NameIndex`, `_build_name_index`, `_name_index_keys`, `_resolve_target`, `visualization.py:126-226`). Arestas cujo `source` ou `target` não resolvem são descartadas. Ordem de saída determinística: nós por `(file_path, line_start, qualified_name)`, arestas por `id`.
- [ ] **Step 6:** `cargo test -p codegraph-graph --test visualize_test` → PASS.
- [ ] **Step 7: Commit** `feat(visualize): export CRG graph payload`.

### Task 2: Agregação e modo `auto`

**Files:**
- Create: `crates/codegraph-graph/src/visualize/aggregate.rs`, goldens `community.json`, `file.json`
- Modify: `scripts/parity/visualize/crg_golden.py`, `visualize_test.rs`

**Interfaces:**
- Produces:
  - `pub fn aggregate_community(data: &Value) -> Value` (port de `_aggregate_community`, `visualization.py:571-683`; inclui `mode`, `community_details` com chaves string e o super-nó sintético `-1` "Uncategorized").
  - `pub fn aggregate_file(data: &Value) -> Value` (port de `_aggregate_file`, `:685-761`).
  - `pub fn has_community_data(data: &Value) -> bool`.
  - `pub enum RenderMode { Auto, Full, Community, File }` (sem clap no `codegraph-graph`; o CLI tem o próprio `ValueEnum` e converte).
  - `pub fn resolve_auto_mode(nodes: usize, edges: usize, max_nodes: usize, max_edges: usize, has_communities: bool) -> RenderMode` (`:770-791`).

- [ ] **Step 1:** Estender `crg_golden.py` para gravar `community.json = _aggregate_community(full)` e `file.json = _aggregate_file(full)`. Rodar o script (comando da Task 1).
- [ ] **Step 2: Testes falhando:**

```rust
#[tokio::test] async fn community_aggregate_matches_crg() { /* canonical(aggregate_community(&full)) == golden("community.json"); ordenar super-nós por id e super-arestas por (source,target) */ }
#[tokio::test] async fn file_aggregate_matches_crg() { /* idem com file.json */ }
#[test] fn auto_mode_thresholds() {
    assert_eq!(resolve_auto_mode(3000, 9000, 3000, 9000, true), RenderMode::Full);
    assert_eq!(resolve_auto_mode(3001, 10, 3000, 9000, true), RenderMode::Community);
    assert_eq!(resolve_auto_mode(10, 9001, 3000, 9000, false), RenderMode::File);
}
#[test] fn aggregate_empty_graph() {
    let empty = json!({"nodes": [], "edges": [], "stats": {}, "flows": [], "communities": []});
    assert_eq!(aggregate_community(&empty)["nodes"], json!([]));
    assert_eq!(aggregate_file(&empty)["nodes"], json!([]));
    assert!(!has_community_data(&empty));
}
```

- [ ] **Step 3:** `cargo test -p codegraph-graph --test visualize_test` → FAIL.
- [ ] **Step 4: Implementar** `aggregate.rs`. Ordem: super-nós por `community_id`, nós de arquivo por `file_path`, super-arestas por `(source, target)`.
- [ ] **Step 5:** mesmo comando → PASS.
- [ ] **Step 6: Commit** `feat(visualize): community and file aggregation`.

### Task 3: Vizinhança (seeds, saltos, caminho, orçamento)

**Files:**
- Create: `crates/codegraph-graph/src/visualize/neighbourhood.rs`, goldens `nb_*.json`
- Modify: `payload.rs` (ramo com seed, port de `_export_seeded`, `visualization.py:360-461`, e `_read_edges_touching_nodes`), `crg_golden.py`, `visualize_test.rs`

**Interfaces:**
- Produces:
  - `pub struct NeighbourhoodSpec { pub seed_symbols: Vec<String>, pub seed_files: Vec<String>, pub seed_flow: Option<String>, pub path_from: Option<String>, pub path_to: Option<String>, pub depth: usize, pub render_depth: Option<usize>, pub max_nodes: usize }` com `is_active()` e `validate() -> Result<Self, VisualizeError>` (port de `NeighbourhoodSpec`, `neighbourhood.py:89-178`; mesmas mensagens de erro).
  - O bloco `neighbourhood` do payload (seeds, hops por nó, `path`, `seeds_requested`, `seeds_dropped`, `truncated`, `max_nodes`, `render_depth`) igual ao do CRG.
  - `pub struct SeedReport { pub seeds: usize, pub seeds_requested: usize, pub seeds_dropped: usize, pub truncated: bool, pub max_nodes: usize, pub node_count: usize }` e `pub fn seed_report(payload: &Value) -> SeedReport` (port do `report.update` de `generate_html`).
- Port fiel de `neighbourhood.py`: `build_adjacency`, `hop_distances`, `shortest_path`/`_bfs_path` (limite `_MAX_PATH_VISITS`; CALLS, IMPORTS_FROM e INHERITS), `resolve_symbol`, `resolve_files` (glob via `globset`), `resolve_flow`, `_parent_files`, `_select_within_budget`, `resolve_seeds`, `extract`.

- [ ] **Step 1:** Estender `crg_golden.py` com casos nomeados, gravando `export_graph_data(store, **kwargs)` em `nb_<caso>.json`. Escolha seeds reais da fixture (imprimir os candidatos com uma consulta e fixar os nomes no script):
  - `symbol_d1`: um símbolo com chamadores e chamados, `depth=1`.
  - `symbol_d2`: o mesmo, `depth=2`, `render_depth=1`.
  - `file_glob`: `seed_files=["<dir da sonda python>/*.py"]`.
  - `flow`: o flow de maior criticidade, pelo nome.
  - `path`: `path_from`/`path_to` com caminho de ≥ 2 saltos.
  - `budget`: `symbol_d2` com `max_nodes=5` (força `seeds_dropped` ou `truncated`).
  - `bare_name`: símbolo dado só pelo nome curto, e `file.py::name`.
  Gravar também `nb_errors.json`: `{caso: str(exc)}` para seed inexistente, `path_from` sem `path_to`, `depth=-1`/`max_nodes=0`.
- [ ] **Step 2: Testes falhando:** um `#[tokio::test]` por caso (`neighbourhood_<caso>_matches_crg`) comparando `canonical` com o golden, mais `neighbourhood_errors_match_crg` comparando `err.to_string()` com `nb_errors.json`, e `seed_report_from_budget_case` (valores do golden `budget`).
- [ ] **Step 3:** `cargo test -p codegraph-graph --test visualize_test neighbourhood` → FAIL.
- [ ] **Step 4: Implementar** `neighbourhood.rs` e o ramo com seed em `payload.rs`. Desempates iguais ao CRG (ordem de inserção/ordenação do Python); onde o Python itera `set`, ordenar por `qualified_name` e registrar no doc comment.
- [ ] **Step 5:** mesmo comando → PASS; depois `cargo test -p codegraph-graph --test visualize_test` → todos PASS.
- [ ] **Step 6: Commit** `feat(visualize): seeded neighbourhood views`.

### Task 4: Página HTML

**Files:**
- Create: `crates/codegraph-mcp-server/assets/visualize/full.html` (conteúdo de `_HTML_TEMPLATE`, `visualization.py:979-2197`), `aggregated.html` (`_AGGREGATED_HTML_TEMPLATE`, `:2208-2992`), `d3.v7.min.js` (cópia de `code_review_graph/assets/d3.v7.min.js`), `LICENSE-code-review-graph`, `LICENSE-d3`; `crates/codegraph-mcp-server/src/visualize.rs`
- Modify: `crates/codegraph-mcp-server/src/lib.rs`

**Interfaces:**
- Consumes: Tasks 1–3 (`export_graph_data`, `aggregate_*`, `resolve_auto_mode`, `has_community_data`, `seed_report`).
- Produces:
  - `pub struct VisualizeOptions { pub mode: RenderMode, pub spec: NeighbourhoodSpec, pub sidecar: bool, pub max_full_nodes: usize, pub max_full_edges: usize }`
  - `pub struct VisualizeOutcome { pub html_path: PathBuf, pub effective_mode: RenderMode, pub report: Option<SeedReport>, pub sidecar_path: Option<PathBuf> }`
  - `pub async fn render_html(query: &GraphQuery, out: &Path, opts: &VisualizeOptions) -> Result<VisualizeOutcome, VisualizeError>` — port de `generate_html` (`visualization.py:821-967`), incluindo `_d3_script_tags` (`:58`), `_write_d3_asset` (`:73`), `_write_sidecar` (`:794`, global `window.__CRG_GRAPH_DATA__`, stem `[A-Za-z0-9._-]{1,64}` senão `graph`), recusa de modo agregado com seed e aviso (`tracing::warn!`) acima de 50 000 nós.

- [ ] **Step 1:** Copiar os templates como texto (sem as aspas `r"""` do Python), conferir com `diff <(python3 -c 'import code_review_graph.visualization as v; print(v._HTML_TEMPLATE, end="")') assets/visualize/full.html` (via `uv run`) → sem diferença; idem `aggregated.html`; `sha256sum` do D3 igual ao do CRG.
- [ ] **Step 2: Testes falhando** (unitários em `visualize.rs`, banco = fixture da Task 1 copiada):

```rust
#[tokio::test] async fn html_full_mode_embeds_payload_and_d3() {
    // render_html(mode Full) → arquivo contém "var graphData = {" e não contém "__GRAPH_DATA__",
    // "__D3_SCRIPTS__" nem "__SIDECAR_SCRIPT__"; d3.v7.min.js existe ao lado com o sha256 do asset.
}
#[tokio::test] async fn html_escapes_script_close_in_payload() {
    // fixture + `update nodes set name = '</script><b>x' where id = (select min(id) from nodes)`;
    // HTML não contém "</script><b>x"; contém "<\\/script><b>x"; o JSON extraído entre
    // "var graphData = " e ";\n" parseia.
}
#[tokio::test] async fn html_placeholder_in_node_name_is_not_expanded() { /* nome "__D3_SCRIPTS__" aparece literal no JSON e só há uma tag <script src="d3.v7.min.js"> */ }
#[tokio::test] async fn html_sidecar_writes_data_js() { /* sidecar=true → graph.data.js começa com "window.__CRG_GRAPH_DATA__ = " e o HTML referencia src="graph.data.js" */ }
#[tokio::test] async fn html_auto_picks_community_over_budget() { /* max_full_nodes=1 → effective_mode Community e HTML usa o template agregado (contém "community_details") */ }
#[tokio::test] async fn html_rejects_aggregate_mode_with_seed() { /* mode Community + seed → Err(InvalidArgs) com a mensagem do CRG */ }
```

- [ ] **Step 3:** `cargo test -p codegraph-mcp-server --lib visualize` → FAIL.
- [ ] **Step 4: Implementar** `visualize.rs`.
- [ ] **Step 5:** mesmo comando → PASS.
- [ ] **Step 6: Commit** `feat(visualize): render interactive HTML page`.

### Task 5: Subcomando `codegraph visualize` e `--serve`

**Files:**
- Modify: `crates/codegraph-mcp-server/src/bin/codegraph.rs` (variante `Visualize` e handler), `crates/codegraph-mcp-server/src/visualize.rs` (`serve`)
- Create: `crates/codegraph-mcp-server/tests/visualize_cli.rs`

**Interfaces:**
- Consumes: `render_html`, `export_*` (Task 6 adiciona os formatos; até lá `--format` só aceita `html` e os outros respondem "not yet").
- Produces: `pub fn serve(dir: &Path, port: u16) -> anyhow::Result<()>` — `TcpListener` em `127.0.0.1:<port>`, GET apenas, entrega só nomes de arquivo simples existentes em `dir` (sem `/` nem `..` após decodificar; senão 404), `Content-Type` por extensão (`html`, `js`, `json`), imprime `Serving at http://localhost:8765/graph.html` e `Press Ctrl+C to stop.`
- Flags (iguais às do CRG, `cli.py:2146-2253`): `--repo` (padrão `.`; aceitar também posicional `[PATH]` como os outros subcomandos), `--mode auto|full|community|file`, `--serve`, `--seed-symbol` (repetível), `--seed-file` (repetível), `--seed-changed`, `--seed-changed-base <REF>` (padrão `HEAD~1`), `--seed-flow`, `--path-from`, `--path-to`, `--depth`, `--render-depth`, `--max-nodes`, `--sidecar`, `--format html|json|graphml|cypher|obsidian|svg`, `--data-dir`.
- Validação: port de `_check_visualize_flags` (`cli.py:1637-1683`), mesmas mensagens, prefixo `visualize: ` e exit 2; `--format svg` → `visualize: SVG export is not supported; use --format html` exit 2.
- `--seed-changed`: arquivos de `git diff --name-only <base>` relativos ao repo (reusar o coletor do `detect_changes`); vazio → `No changed files against <base>; nothing to seed.` no stderr e exit 0.
- Saída: `Visualisation (<label>): <path>` (port de `_describe_visualization`, `cli.py:1703`), linhas de `_print_seed_budget` (`cli.py:1686`), `Payload sidecar: …`, e `Open in browser to explore.` quando não há `--serve`.

- [ ] **Step 1: Testes falhando** em `visualize_cli.rs` (rodam o binário com `assert_cmd` ou `std::process::Command` sobre uma cópia da fixture em `<tmp>/.code-review-graph/graph.db`):
  - `visualize_writes_graph_html` → exit 0, stdout contém `Visualisation (auto): ` e o arquivo existe.
  - `visualize_rejects_unknown_seed` (`--seed-symbol does_not_exist`) → exit 2, stderr começa com `visualize: `.
  - `visualize_rejects_depth_without_seed` (`--depth 3`) → exit 2, stderr contém `--depth only applies to a seeded view`.
  - `visualize_rejects_aggregate_with_seed` (`--mode community --seed-symbol <real>`) → exit 2.
  - `visualize_rejects_svg` → exit 2.
  - `visualize_seed_changed_without_changes` (repo git limpo com 1 commit; `--seed-changed --seed-changed-base HEAD`) → exit 0, stderr `No changed files against HEAD; nothing to seed.`
  - `serve_rejects_path_traversal`: chamar `serve` numa thread com porta livre (aceitar `port` 0 nos testes via função interna `serve_on(listener)`), pedir `GET /../graph.db` e `GET /graph.html` → 404 e 200.
- [ ] **Step 2:** `cargo test -p codegraph-mcp-server --test visualize_cli` → FAIL.
- [ ] **Step 3: Implementar** a variante, o handler e `serve`. Porta ocupada → `visualize: cannot bind 127.0.0.1:8765: <erro>` e exit 1.
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(cli): add codegraph visualize`.

### Task 6: Exports `json`, `graphml`, `cypher`, `obsidian`

**Files:**
- Create: `crates/codegraph-graph/src/visualize/formats.rs`, goldens `export.json`, `export.graphml`, `export.cypher`, `obsidian/` (diretório)
- Modify: `crg_golden.py`, `visualize_test.rs`, `codegraph.rs` (ligar `--format`)

**Interfaces:**
- Produces (port de `exports.py:33-460`, mensagens `JSON exported: …`, `GraphML exported: …`, `Neo4j Cypher exported: …`, `Obsidian vault exported: …`):
  - `pub async fn export_json(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError>`
  - `pub async fn export_graphml(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError>`
  - `pub async fn export_cypher(q: &GraphQuery, out: &Path) -> Result<PathBuf, VisualizeError>`
  - `pub async fn export_obsidian(q: &GraphQuery, out_dir: &Path) -> Result<PathBuf, VisualizeError>` (inclui `_obsidian_slug(s)`, `_yaml_scalar`; limpa só arquivos que ele mesmo gerou, como o CRG).

- [ ] **Step 1:** Estender `crg_golden.py` chamando os quatro exporters do CRG.
- [ ] **Step 2: Testes falhando:** `export_json_matches_crg` (JSON parseado, canonizado), `export_graphml_matches_crg`, `export_cypher_matches_crg` (**bytes**, depois de ordenar as linhas de nós e de arestas se o CRG não ordena — ver o código; se o CRG emite em ordem determinística do banco, comparar bytes direto), `export_obsidian_matches_crg` (mesmo conjunto de arquivos e conteúdo byte a byte), `cypher_escapes_quotes_and_backslash` (nó `a'b\c` vira o literal do `_cypher_escape`).
- [ ] **Step 3:** `cargo test -p codegraph-graph --test visualize_test export` → FAIL.
- [ ] **Step 4: Implementar** `formats.rs` e ligar no `codegraph.rs`.
- [ ] **Step 5:** mesmo comando → PASS; `cargo test -p codegraph-mcp-server --test visualize_cli` → PASS (acrescentar `visualize_format_graphml_writes_file`).
- [ ] **Step 6: Commit** `feat(visualize): json, graphml, cypher and obsidian exports`.

### Task 7: Paridade num repo real, checagem no navegador e docs

**Files:**
- Create: `scripts/parity/visualize/compare_visualize.py`, `docs/parity/visualize.md`
- Modify: `README.md`, `CLAUDE.md` (seção "Running locally"), `docs/parity/mcp-inventory.md` (nota: `visualize` é só CLI, como no CRG), `PLANO.md` (Fase 5: visualização ✅), `CHANGELOG.md`

- [ ] **Step 1: `compare_visualize.py --repo <dir> [--seed-symbol X]`**: copia o `graph.db` do repo para dois diretórios, roda `codegraph visualize --mode full --data-dir A` e `code-review-graph visualize --mode full --data-dir B` (CRG da fonte) sobre o **mesmo banco**, extrai `graphData` dos dois HTML e compara canonizado; repete para `--mode community`, `--mode file` e um caso com seed. Imprime contagens e as 10 primeiras diferenças.
- [ ] **Step 2:** Rodar neste repo (`codegraph build .` antes) e em `../code-review-graph`. Esperado: 0 diferenças nos quatro casos. Registrar tempos (`/usr/bin/time`) dos dois lados e o tamanho do HTML em `docs/parity/visualize.md`.
- [ ] **Step 3: Checagem no navegador:** abrir `graph.html` gerado neste repo (`codegraph visualize --serve`) num navegador; conferir que o grafo desenha, o zoom funciona, a busca acha um símbolo, o duplo clique numa comunidade expande e o console não tem erros. Repetir com `--seed-symbol` e `--path-from/--path-to`. Anotar o resultado em `docs/parity/visualize.md`.
- [ ] **Step 4: Docs:** README (seção "Visualizar o grafo" com 3 exemplos: padrão, `--seed-changed`, `--format graphml`), CLAUDE.md (`codegraph visualize . [--serve] [--seed-symbol X]`), PLANO.md, CHANGELOG.
- [ ] **Step 5:** `cargo test -p codegraph-graph --test visualize_test && cargo test -p codegraph-mcp-server --test visualize_cli && cargo clippy -p codegraph-graph -p codegraph-mcp-server --all-targets --all-features` → PASS e sem warnings novos nos arquivos tocados.
- [ ] **Step 6: Commit** `docs: close Fase 5 visualization` e `cargo clean` (memória do projeto: rodar ao fechar cada plano).
