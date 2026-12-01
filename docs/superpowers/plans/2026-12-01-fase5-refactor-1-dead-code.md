# Refactor, plano 1 (dead_code e suggest) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ferramenta MCP/CLI `refactor` com os modos `dead_code` e `suggest`, iguais aos de
code-review-graph v2.4.0 sobre o mesmo `graph.db`; o modo `rename` fica para o plano 2.

**Architecture:** Port de `find_dead_code` e `suggest_refactorings`
(`../code-review-graph/code_review_graph/refactor.py:1885-2496`) para um módulo novo
`codegraph-graph/src/refactor/`, que lê o SQLite com as mesmas consultas do CRG (mesma ordem de
linhas). A detecção de arquivo de teste sobe do `codegraph-parser` para o `codegraph-core` para o
`codegraph-graph` poder usá-la. O executor (`codegraph-mcp-tools`) faz o recorte da resposta como
`tools/refactor_tools.py`; o servidor e o CLI só despacham.

**Tech Stack:** Rust, rusqlite (SQLite bundled com JSON1), regex, serde_json; Python/uv só nos
scripts de paridade.

**Spec:** `docs/superpowers/specs/2026-12-01-fase5-refactor-design.md`

## Global Constraints

- Paridade é o critério: mesma lista, mesma ordem e mesmos campos que o CRG sobre o mesmo
  `graph.db` construído pelo CRG. Diferenças com `graph.db` construído pelo Rust só são
  documentadas.
- Referência de comportamento: `../code-review-graph` v2.4.0; o harness roda o CRG da fonte com
  `uv run --frozen --project ../code-review-graph`.
- Nome da ferramenta: `refactor` (sem `_tool`). Parâmetros: `mode` (`rename|dead_code|suggest`),
  `old_name`, `new_name`, `kind`, `file_pattern`, `repo_root`, `max_results` (padrão 50, teto
  150, inteiro ≥ 1), `detail_level` (`standard|minimal`).
- Sem `_hints` nas respostas.
- `repo_root`: aceito só se o caminho canônico for a raiz do projeto servido; senão erro citando
  que `repo_root` por chamada é do item multi-repo da Fase 5.
- Dependências entre crates só para baixo (`CLAUDE.md`, "Crate layering").
- Arquivos novos começam com duas linhas `// ABOUTME:` (`# ABOUTME:` em Python).
- `cargo fmt --all`; `max_width = 100`.
- Nenhuma outra ferramenta muda de resultado.

## Review Focus

1. Nome não-ASCII (`Οσ`, `Ação`) em classe candidata e em alvo de CALLS: o laço de sufixos de
   `member_call_names` fatia por caractere, nunca por byte; nada entra em pânico e o resultado
   bate com o `_ascii_fold` do CRG. Teste na Task 4.
2. `file_pattern` com `%` ou `_`: mesmo `LIKE '%…%'` do CRG (o `_` casa qualquer caractere),
   sem escapar. Teste na Task 3.
3. `extra` inválido, vazio, `decorators` como string em vez de lista: trata como o CRG
   (string vira lista de um item; JSON inválido = sem extras), sem erro. Teste na Task 3.
4. Repositório clonado dentro de um diretório `tests/` ou `test/`: só o caminho relativo à raiz
   decide se é teste. Teste na Task 1 (core) e na Task 3 (dead code).
5. Banco sem comunidades (`--skip-postprocess`): `suggest` devolve só os `remove`, sem erro.
   Teste na Task 5.

---

### Task 1: Detecção de teste no `codegraph-core`

**Files:**
- Create: `crates/codegraph-core/src/test_detection.rs` (conteúdo movido de
  `crates/codegraph-parser/src/languages/test_detection.rs`)
- Modify: `crates/codegraph-core/src/lib.rs` (`pub mod test_detection;`),
  `crates/codegraph-core/Cargo.toml` (`regex = { workspace = true }`)
- Modify: `crates/codegraph-parser/src/languages/test_detection.rs` → vira
  `pub use codegraph_core::test_detection::*;` (os chamadores do parser não mudam)

**Interfaces:**
- Produces: `codegraph_core::test_detection::{is_test_file, is_test_file_with_helper_dirs,
  is_test_function, is_test_runner_name}`.
- `pub fn is_test_file_with_helper_dirs(rel_path: &str) -> bool`: `is_test_file` mais
  `_TEST_HELPER_DIR_PATTERNS` do CRG (`(?:^|[\\/])test[_-]utils?[\\/]`), testado depois de
  `TEST_DIR_PATTERNS` e antes de `SINGULAR_TEST_DIR_RE`, como `parser.py:2688`.

- [ ] **Step 1: Mover o arquivo e os testes dele para o core, sem mudar comportamento**

Run: `cargo test -p codegraph-core test_detection && cargo test -p codegraph-parser`
Expected: PASS (mesmos testes de antes, agora no core).

- [ ] **Step 2: Teste que falha**

```rust
#[test]
fn helper_dirs_count_only_when_asked() {
    assert!(!is_test_file("libs/test-utils/mock.ts"));
    assert!(is_test_file_with_helper_dirs("libs/test-utils/mock.ts"));
    assert!(is_test_file_with_helper_dirs("test_util/x.py"));
    assert!(!is_test_file_with_helper_dirs("src/app.py"));
    // Absolute path: no directory rule applies, only basename patterns.
    assert!(!is_test_file_with_helper_dirs("/tmp/test-utils/app.py"));
}
```

Run: `cargo test -p codegraph-core helper_dirs_count_only_when_asked` → FAIL (função não existe).

- [ ] **Step 3: Implementar `is_test_file_with_helper_dirs`**, compartilhando o corpo com
  `is_test_file` por um `fn is_test_file_inner(rel_path, helper_dirs: bool)`.

- [ ] **Step 4: Rodar** `cargo test -p codegraph-core -p codegraph-parser` → PASS.

- [ ] **Step 5: Commit** `refactor(core): move test detection to codegraph-core`

---

### Task 2: Predicados de entry point reutilizáveis

**Files:**
- Modify: `crates/codegraph-graph/src/analysis/flows/entry.rs`
- Modify: `crates/codegraph-graph/src/analysis/mod.rs` (tornar `decorators_from_extra`
  `pub(crate)`)
- Test: no próprio `entry.rs` (`#[cfg(test)]`)

**Interfaces:**
- Produces (todas `pub(crate)`):
  - `fn has_framework_decorator_in(decorators: &[String]) -> bool`
  - `fn has_override_decorator(decorators: &[String]) -> bool` — regex do CRG
    `^(?:java\.lang\.)?Override$` (`flows.py:403`).
  - `fn matches_entry_name_for(name: &str, language: Option<&str>) -> bool`
  - `fn decorators_from_extra(extra: Option<&str>) -> Vec<String>` (já existe)
- As funções antigas sobre `&AnalysisNode` passam a delegar; `detect_entry_points` não muda.

- [ ] **Step 1: Teste que falha**

```rust
#[test]
fn override_decorator_matches_java_spellings_only() {
    let d = |s: &str| vec![s.to_string()];
    assert!(has_override_decorator(&d("Override")));
    assert!(has_override_decorator(&d("java.lang.Override")));
    assert!(!has_override_decorator(&d("Overrides")));
    assert!(!has_override_decorator(&d("x.Override")));
    assert!(matches_entry_name_for("register", Some("php")));
    assert!(!matches_entry_name_for("register", Some("python")));
}
```

- [ ] **Step 2:** `cargo test -p codegraph-graph override_decorator` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4:** `cargo test -p codegraph-graph --test analysis_flows_test` e o teste novo → PASS
  (flows inalterados).
- [ ] **Step 5: Commit** `refactor(graph): expose entry-point predicates for dead code`

---

### Task 3: `find_dead_code`, candidatos e exclusões

Porta `refactor.py:1955-2232` até o ponto em que a evidência de arestas é consultada
(`incoming = ...`); nesta task todo candidato que passa pelas exclusões e não tem aresta
**exata** `CALLS`/`IMPORTS_FROM`/`REFERENCES`/`INHERITS` para o seu `qualified_name`, nem
`TESTED_BY` saindo dele, é morto. A Task 4 acrescenta a evidência indireta.

**Files:**
- Create: `crates/codegraph-graph/src/refactor/mod.rs` (`pub mod dead_code; pub mod suggest;`
  e reexports), `crates/codegraph-graph/src/refactor/dead_code.rs`
- Modify: `crates/codegraph-graph/src/lib.rs` (`pub mod refactor;`),
  `crates/codegraph-graph/src/graph_query/mod.rs` (método async)
- Test: `crates/codegraph-graph/tests/refactor_dead_code_test.rs` (helper local que insere
  linhas completas: `kind, name, qualified_name, file_path, line_start, language, parent_name,
  params, return_type, is_test, extra` e arestas com `file_path`/`extra`; caminhos absolutos sob
  a raiz do `TempDir`, como o CRG grava)

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DeadSymbol {
    pub name: String,            // sanitize_name
    pub qualified_name: String,  // sanitize_name
    pub kind: String,
    pub file: String,            // = file_path
    pub file_path: String,
    pub relative_path: String,   // relativo a root; o file_path se estiver fora
    pub line: Option<i64>,
    pub language: Option<String>,
}

pub fn find_dead_code(
    conn: &rusqlite::Connection,
    root: &std::path::Path,
    kind: Option<&str>,
    file_pattern: Option<&str>,
) -> rusqlite::Result<Vec<DeadSymbol>>;

impl GraphQuery {
    pub async fn find_dead_code(&self, kind: Option<String>, file_pattern: Option<String>)
        -> anyhow::Result<Vec<DeadSymbol>>; // root = self.store().root()
}
```

Serializar com os campos na ordem do CRG (`name, qualified_name, kind, file, file_path,
relative_path, line, language`).

Decisões que o código do CRG não deixa óbvias:
- Candidatos: SQL literal do `get_nodes_by_kind` do CRG,
  `SELECT * FROM nodes WHERE kind IN (…) [AND file_path LIKE ?]` com `%pattern%`, sem
  `ORDER BY` (mesmo plano de consulta, mesma ordem). `kind` ausente = `["Function", "Class"]`.
- "Arquivo de teste" = `is_test_file_with_helper_dirs` do caminho relativo a `root` (Task 1);
  caminho fora da raiz usa só o basename (passar o caminho absoluto, que o core já trata assim).
- `type_ref_names`: `[A-Z][A-Za-z0-9_]*` em `params` e `return_type` de todo nó
  `Function`/`Test` (`_collect_type_referenced_names`).
- Ordem das exclusões: a do laço `for node in candidates` do CRG, linha a linha (teste/arquivo de
  teste, `.d.ts`, dunder, `constructor` com `parent_name`, `verilog_kind`, `xslt_kind` com
  `match`, `abstract`, entry point = framework/override/nome, classe em `type_ref_names`, classe
  com decorator de framework, base de framework `_FRAMEWORK_BASE_CLASSES` pelo `INHERITS`
  da classe ou da classe dona, sufixos CDK na classe e no `parent_name`, decorators
  `property|abstractmethod|classmethod|staticmethod|*.abstractmethod|HostListener*`,
  `dataclass` em classe, override de `@abstractmethod` da base).
- `extra` lido com `serde_json`; inválido = objeto vazio; `decorators` string = lista de um.

- [ ] **Step 1: Testes que falham** — portar de `../code-review-graph/tests/test_refactor.py`
  (classe `TestFindDeadCode` e `TestFindDeadCodeJavaAnnotations`), um `#[test]` cada, com os
  mesmos nós e asserções: `test_find_dead_code`, `_response_fields`,
  `_relative_path_without_root` (aqui: `file_path` fora de `root` → `relative_path` = `file_path`),
  `_excludes_called` (aresta exata), `_excludes_entry_points`, `_excludes_tests`,
  `_kind_filter`, `_file_pattern`, `_excludes_dunder`, `_excludes_constructor`,
  `_excludes_angular_lifecycle`, `_excludes_decorated_entry`, `_excludes_type_referenced_class`,
  `_excludes_return_type_reference`, `_excludes_orm_model`, `_excludes_pydantic_settings`,
  `_excludes_agent_tool`, `_excludes_alembic_upgrade`, `_excludes_mock_variables`,
  `_excludes_angular_decorated_class`, `_excludes_parsed_python_decorated_class`,
  `_excludes_property`, `test_override_is_not_dead_code`,
  `test_junit_lifecycle_outside_a_test_file_is_not_dead_code`,
  `test_a_genuinely_unreferenced_method_is_still_reported`,
  `test_annotation_forms_the_parser_really_stores`. Mais os da Review Focus:

```rust
#[test]
fn file_pattern_keeps_like_wildcards() {
    // nodes in src/a_b.py and src/axb.py; pattern "a_b" matches both, like SQL LIKE.
    let dead = find_dead_code(&conn, root, None, Some("a_b")).unwrap();
    assert_eq!(names(&dead), vec!["f_ab", "f_axb"]);
}

#[test]
fn malformed_extra_and_string_decorators_do_not_fail() {
    // extra = "not json" on one node, {"decorators": "property"} on another.
    let dead = find_dead_code(&conn, root, None, None).unwrap();
    assert_eq!(names(&dead), vec!["plain"]); // the @property one is excluded
}

#[test]
fn checkout_under_tests_dir_is_not_test_code() {
    // root = <tmp>/tests/repo; node in <root>/src/app.py, no callers.
    assert_eq!(names(&find_dead_code(&conn, &root, None, None).unwrap()), vec!["orphan"]);
}
```

- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_dead_code_test` → FAIL (módulo
  não existe).
- [ ] **Step 3: Implementar** `find_dead_code` e `GraphQuery::find_dead_code` (via `with_conn`).
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(refactor): dead code candidates and exclusions`

---

### Task 4: `find_dead_code`, evidência indireta de uso

Porta a leitura única das arestas e a evidência de `refactor.py:2034-2128` e `2271-2398`.

**Files:**
- Modify: `crates/codegraph-graph/src/refactor/dead_code.rs`
- Test: `crates/codegraph-graph/tests/refactor_dead_code_test.rs`

**Interfaces:**
- Consumes: `find_dead_code` da Task 3 (mesma assinatura).
- Produces: nenhuma API nova.

Decisões:
- Leitura de arestas: SQL do CRG verbatim (`refactor.py:2039-2049`), com as chaves
  `claimed_endpoint`, `inherited_endpoint`, `inherited_through`; arestas cujo `file_path` casa
  `\.stories\.[jt]sx?$` entram só em `class_bases`/`base_targets`/`importer_files`.
- `name_counts`: SQL verbatim
  `SELECT name, COUNT(*) FROM nodes WHERE kind IN ('Function', 'Class') AND is_test = 0 GROUP BY name`.
- `compatible_edge_languages(language)`: `casefold` em
  `{javascript, typescript, tsx, html}` → a família inteira; senão só a própria linguagem;
  linguagem vazia/ausente → `bare_files_all`.
- `ascii_fold`: minúsculas só em `A-Z` (como `_ascii_fold`/`LIKE`), nunca `to_lowercase`.
- Sufixos de `member_call_names`: percorrer `char_indices` do alvo dobrado; para cada `.` na
  posição de caractere `end`, considerar `start` em `max(0, end - max_class_name_length)..end`
  **em caracteres**, com `max_class_name_length` em caracteres.
- `package_segments`: segmentos de diretório do caminho relativo a `root` (senão o caminho
  inteiro), com ≥ 4 caracteres e fora de `home|src|lib|app`.
- Override com base em C#: `_csharp_member_scopes` (SQL verbatim de `refactor.py:1944-1952`),
  carregado só na primeira vez que um nó C# precisa.

- [ ] **Step 1: Testes que falham** — portar `test_find_dead_code_excludes_subclassed_class`,
  `_bare_calls_use_js_family_without_apex`, `_bare_inheritance_uses_js_family_without_apex`,
  `_bare_name_not_tricked_by_unrelated_caller`, e as classes `TestFindDeadCodeWithReferences`,
  `TestFindDeadCodeWithTestedBy`, `TestTransitiveImportResolution`,
  `TestFindDeadCodeModuleScope`; dos arquivos `test_dead_code_edge_evidence.py`,
  `test_storybook_dead_code.py`, `test_csharp_dead_code_overrides.py` e
  `test_inherited_calls.py`, os casos que chamam `find_dead_code`. Mais:

```rust
#[test]
fn non_ascii_class_names_do_not_panic_and_fold_like_sqlite() {
    // Class "Οσ" (no edges) and a CALLS edge with target "Οσ.run" from another file.
    // Class "Ação" with CALLS target "AÇÃO.x": é/ç/ã are not folded, so it stays dead.
    let dead = find_dead_code(&conn, root, Some("Class"), None).unwrap();
    assert_eq!(names(&dead), vec!["Ação"]);
}
```

- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_dead_code_test` → os novos FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4:** mesmo comando → PASS (inclusive os da Task 3).
- [ ] **Step 5: Commit** `feat(refactor): dead code edge evidence like code-review-graph`

---

### Task 5: `suggest_refactorings`

**Files:**
- Create: `crates/codegraph-graph/src/refactor/suggest.rs`
- Modify: `crates/codegraph-graph/src/graph_query/mod.rs`
- Test: `crates/codegraph-graph/tests/refactor_suggest_test.rs`

**Interfaces:**
- Consumes: `find_dead_code(conn, root, None, None)`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Suggestion {
    #[serde(rename = "type")]
    pub kind: String,          // "remove" | "move"
    pub description: String,
    pub symbols: Vec<String>,
    pub rationale: String,
}
pub fn suggest_refactorings(conn: &rusqlite::Connection, root: &std::path::Path)
    -> rusqlite::Result<Vec<Suggestion>>;
impl GraphQuery { pub async fn suggest_refactorings(&self) -> anyhow::Result<Vec<Suggestion>>; }
```

Textos copiados verbatim de `refactor.py:2422-2490` (`Remove unused {kind.lower()} '{name}'`,
`Move '{name}' from '{src}' to '{tgt}'`, rationales, `community-{id}` sem nome). SQL verbatim:
`SELECT id, name FROM communities`, `SELECT qualified_name FROM nodes WHERE community_id = ?`,
funções por `SELECT * FROM nodes WHERE kind IN ('Function')` (sem `verilog_kind`),
`SELECT * FROM edges WHERE target_qualified = ? ORDER BY id`. Os `remove` vêm primeiro.

- [ ] **Step 1: Testes que falham** — portar `test_suggest_refactorings` e
  `test_suggestion_structure`, mais:

```rust
#[test]
fn move_when_all_callers_are_in_one_other_community() {
    // f in community 1 ("alpha"), called only by g and h in community 2 ("beta").
    let s = suggest_refactorings(&conn, root).unwrap();
    let mv: Vec<_> = s.iter().filter(|x| x.kind == "move").collect();
    assert_eq!(mv[0].description, "Move 'f' from 'alpha' to 'beta'");
}

#[test]
fn no_communities_gives_only_remove_suggestions() {
    let s = suggest_refactorings(&conn, root).unwrap();
    assert!(s.iter().all(|x| x.kind == "remove"));
}
```

- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_suggest_test` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(refactor): community-driven refactoring suggestions`

---

### Task 6: Ferramenta MCP `refactor` e comando `codegraph refactor`

**Files:**
- Modify: `crates/codegraph-mcp-tools/src/graph_tool_schemas.rs` (schema `refactor`; contagem
  em `test_tool_names` 32 → 33)
- Modify: `crates/codegraph-mcp-tools/src/graph_tool_executor.rs` (arm + `execute_refactor`)
- Modify: `crates/codegraph-mcp-server/src/official_server.rs` (`#[tool] refactor`)
- Create: `crates/codegraph-mcp-server/src/refactor_cli.rs`; Modify:
  `crates/codegraph-mcp-server/src/lib.rs`, `crates/codegraph-mcp-server/src/bin/codegraph.rs`
  (`Commands::Refactor`, como `Commands::Wiki`)
- Test: `crates/codegraph-mcp-tools/tests/refactor_tool_test.rs`,
  `crates/codegraph-mcp-server/tests/tool_cli_integration.rs` (caso novo)

**Interfaces:**
- Consumes: `GraphQuery::find_dead_code`, `GraphQuery::suggest_refactorings`.
- Produces: tool `refactor`; resposta `{"tool": "refactor", "parameters": {...}, "result": R}`,
  com `R` igual ao dict do CRG (`refactor_tools.py:42-170`):
  - `dead_code`: `{status: "ok", summary: "Found {total} dead code symbol(s){shown_of}.",
    dead_code, total, truncated}`; `minimal` mantém `name, kind, relative_path, line`.
  - `suggest`: `{status: "ok", summary: "Generated {total} refactoring suggestion(s){shown_of}.",
    suggestions, total, truncated}`; `minimal` mantém `type, description, symbols`.
  - `mode` inválido: `{status: "error", error: "Invalid mode '{m}'. Must be one of: dead_code, rename, suggest"}`.
  - `rename` sem `old_name`/`new_name`: o erro do CRG; com os dois:
    `{status: "error", error: "rename mode is not available yet"}` (o plano 2 substitui).
  - `max_results` < 1 ou não inteiro: erro de parâmetro; recorte `min(max_results, 150)` com
    `shown_of` já existente no executor.
  - `repo_root` de outro repositório: `{status: "error", error: …}` conforme Global Constraints.
- `codegraph refactor <rename|dead_code|suggest> [--old-name] [--new-name] [--kind Function|Class]
  [--path SUBSTR] [--repo PATH]` imprime `R` com `serde_json::to_string_pretty`; exit 0 em `ok`,
  1 em `error`; sem `graph.db`: `refactor: no graph at …; run \`codegraph build\` first`, exit 1.
  `rename` sem os dois nomes: erro de uso do clap ("rename requires --old-name and --new-name").
- `refactor` ainda fica no cache LRU (nesta fase só lê o grafo); o plano 2 o põe em
  `UNCACHED_TOOLS` junto com `apply_refactor`, como o design pede.

- [ ] **Step 1: Testes que falham** (`refactor_tool_test.rs`, sobre um fixture com 3 funções
  mortas): `dead_code_response_matches_crg_shape` (chaves, `summary` exato),
  `max_results_truncates_response_only` (`max_results: 2` → 2 itens, `total` 3,
  `truncated: true`, summary com `, showing 2 of 3`), `minimal_projects_fields`,
  `invalid_mode_is_an_error`, `rename_not_available_yet`, `foreign_repo_root_is_rejected`;
  no CLI, `refactor_dead_code_prints_result_json`.
- [ ] **Step 2:** `cargo test -p codegraph-mcp-tools --test refactor_tool_test` → FAIL.
- [ ] **Step 3: Implementar** schema, executor, `#[tool]` e o comando.
- [ ] **Step 4:** `cargo test -p codegraph-mcp-tools && cargo test -p codegraph-mcp-server --lib
  --test tool_cli_integration` → PASS (inclui `every_graph_tool_is_exposed_over_mcp`).
- [ ] **Step 5: Commit** `feat(refactor): refactor tool and command (dead_code, suggest)`

---

### Task 7: Paridade com o CRG e documentação

**Files:**
- Create: `scripts/parity/refactor/corpus/` (fontes pequenas Python, TS e Java que exercitam as
  exclusões: entry points, decorators, ORM/Pydantic, mocks, subclasses, barrel, override,
  storybook), `scripts/parity/refactor/crg_golden.py` (constrói o `graph.db` com o CRG a
  partir do corpus, grava `crates/codegraph-graph/tests/fixtures/refactor/graph.db` e os
  goldens JSON de `find_dead_code(root=…)` e `suggest_refactorings` para esse banco e para
  `crates/codegraph-graph/tests/fixtures/visualize/graph.db`),
  `scripts/parity/refactor/compare_refactor.py` (para um `graph.db` qualquer: CRG
  `refactor_func` vs `codegraph refactor` em `dead_code` e `suggest`, `max_results=150` e sem
  teto via chamada direta das funções; reporta só-CRG, só-Rust e diferenças de ordem)
- Create: `crates/codegraph-graph/tests/refactor_golden.rs`, `docs/parity/refactor.md`
- Modify: `docs/parity/mcp-inventory.md` (`refactor_tool` parcial: `dead_code`/`suggest`),
  `CLAUDE.md` (lista de ferramentas), `PLANO.md` (Fase 5)

**Interfaces:**
- Consumes: `find_dead_code`, `suggest_refactorings`, `codegraph refactor`.

- [ ] **Step 1: Gerar fixture e goldens**

Run: `uv run --frozen --project ../code-review-graph python scripts/parity/refactor/crg_golden.py`
Expected: `graph.db` e `*.json` em `crates/codegraph-graph/tests/fixtures/refactor/`.

- [ ] **Step 2: Teste golden** — `refactor_golden.rs` lê cada banco, chama as duas funções com
  `root` = o `root` gravado pelo script e compara com `assert_eq!` ao JSON (lista inteira, em
  ordem).

Run: `cargo test -p codegraph-graph --test refactor_golden` → PASS. Divergência: corrigir o port
(Tasks 3–5), não o golden.

- [ ] **Step 3: Medir em bancos reais construídos pelo CRG** — este repo e
  `../code-review-graph` (`code-review-graph build` da fonte num diretório temporário):

Run: `python3 scripts/parity/refactor/compare_refactor.py <graph.db> <repo>`
Expected: 0 só-CRG, 0 só-Rust, 0 diferenças de ordem. Registrar os números e, à parte, os de um
`graph.db` construído pelo Rust (só documentados) em `docs/parity/refactor.md`.

- [ ] **Step 4: Docs** — inventário, `CLAUDE.md`, `PLANO.md` (Fase 5: refactor plano 1 feito,
  plano 2 = `rename`/`apply_refactor`).
- [ ] **Step 5: Verificação final**

Run: `cargo fmt --all --check && cargo test -p codegraph-core -p codegraph-parser
-p codegraph-graph -p codegraph-mcp-tools -p codegraph-mcp-server`
Expected: PASS.

- [ ] **Step 6: Commit** `test(refactor): parity goldens against code-review-graph` e
  `docs: refactor plano 1 in PLANO and inventory`; ao fechar, `cargo clean`.
