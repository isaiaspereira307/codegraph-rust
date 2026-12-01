# Refactor, plano 2 (rename e apply_refactor) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** fechar as 2 ferramentas MCP/CLI que faltam do inventário do code-review-graph v2.4.0:
`refactor` com `mode=rename` (preview) e `apply_refactor` (aplica ou simula o preview), com mesmos
parâmetros, respostas e diffs do CRG. O modo `dead_code`/`suggest` já veio no plano 1.

**Architecture:** o preview pendente passa a morar em `.code-review-graph/refactors.db` (banco
próprio, TTL de 600 s), escolha B1 do spec. Isso mantém o `write.lock` e o `data_version` do
`graph.db` intactos: `refactor` continua só lendo o grafo, e `apply_refactor` só escreve nos
arquivos do repositório. A lógica fica em `codegraph-graph/src/refactor/`; executor, servidor e
CLI só despacham.

**Tech Stack:** Rust, rusqlite (bundled), tree-sitter/tree-sitter-python/tree-sitter-typescript
para os casos estruturados de Python e JS/TS, serde_json, regex. Python/uv só nos scripts de
paridade.

**Spec:** `docs/superpowers/specs/2026-12-01-fase5-refactor-design.md` (decisões 1 e 2).
**Depende de:** plano 1 (`docs/superpowers/plans/2026-12-01-fase5-refactor-1-dead-code.md`).

## Pontos de integração (confirmados no código)

- `graph_tool_schemas.rs:60` — `GraphToolSchemas::all()`; hoje 32 schemas; `test_tool_names` também
  em `:973-1050`. Depois do plano 1 são 33; com `apply_refactor`, 34.
- `graph_tool_executor.rs:8-21` — `UNCACHED_TOOLS`; adicionar `refactor` e `apply_refactor` aqui.
  `execute` em `:340-492` valida o schema antes do dispatch; erros de parâmetro usam
  `McpError::Protocol`.
- `official_server.rs:913-925` — `every_graph_tool_is_exposed_over_mcp` compara com os nomes do
  executor mais `build_or_update_graph` (hoje 33 expostos; depois do plano 2, 35).
- `wiki_cli.rs:9-79` — modelo para o subcomando; `bin/codegraph.rs:52-259` (`Commands`) e `:611-747`
  (dispatch); `tool_cli.rs:49-87` para `tool run`.
- `sqlite_store/mod.rs:20-36,46-102` — raiz e `.gitignore`; `schema_v15.sql` não muda.
- `mcp-tools/src/wiki.rs:343-412` — modelo de validação de caminho com canonicalize + `starts_with`.

## Global Constraints

- Paridade com o CRG sobre o mesmo `graph.db` é o critério: mesmos parâmetros, campos, ordem e
  texto de diff. Diferenças só de armazenamento interno do preview são permitidas e documentadas.
- Referência: `../code-review-graph` v2.4.0; use `uv run --frozen --project ../code-review-graph`.
- Nomes sem sufixo `_tool`: `refactor` e `apply_refactor`. `apply_refactor` recebe
  `refactor_id`, `repo_root`, `dry_run`, `max_diff_files` (padrão e teto do CRG).
- `repo_root`: aceito só se o caminho canônico for a raiz do projeto servido. Outro repositório
  dá erro citando que `repo_root` por chamada é item da Fase 5 (multi-repo).
- Anti-meta: escrever fora da raiz, editar texto dentro de string/comentário, aplicar preview cujo
  arquivo mudou de forma que a coluna não aponta mais para o nome antigo. Nesses casos, recusar.
- `refactor` e `apply_refactor` fora do cache LRU do executor (`UNCACHED_TOOLS`): `rename` gera
  `refactor_id` novo e `apply` tem efeito colateral.
- Dependências entre crates só para baixo; arquivos novos começam com duas linhas `// ABOUTME:`;
  `cargo fmt --all`, `max_width = 100`.
- Nenhuma outra ferramenta muda de resultado.

## Review Focus

1. Coluna 1-based e contagem em caracteres, nunca bytes: nomes não-ASCII (`Οσ`, `Ação`) e tabs.
2. `apply_refactor` recusa symlink cujo destino real fica fora da raiz; compara arquivo antes de
   escrever (hash/conteúdo do preview), não aplica às cegas.
3. `dry_run` mantém o preview válido; `max_diff_files` limita quantos diffs são devolvidos, não
   quantas edições são aplicadas.
4. Expiração de 600 s lida no `apply` e limpeza de expirados a cada `rename`/`apply`.
5. `codegraph refactor rename` pelo CLI persiste o preview e pode ser aplicado depois por
   `codegraph tool run apply_refactor` — consequência da decisão B, divergência intencional.

---

### Task 1: banco de previews pendentes

**Files:**
- Create: `crates/codegraph-graph/src/refactor/pending.rs`
- Modify: `crates/codegraph-graph/src/refactor/mod.rs`, `crates/codegraph-graph/Cargo.toml`
- Test: `crates/codegraph-graph/tests/refactor_pending_test.rs`

**Interfaces:**

```rust
pub struct PendingRefactor {
    pub id: String,
    pub created_at: i64,          // epoch seconds
    pub repo_root: String,
    pub old_name: String,
    pub new_name: String,
    pub edits: String,            // JSON com todas as edições
}

pub fn open_pending(root: &std::path::Path) -> rusqlite::Result<rusqlite::Connection>;
pub fn save_pending(conn: &rusqlite::Connection, p: &PendingRefactor) -> rusqlite::Result<()>;
pub fn load_pending(conn: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<PendingRefactor>>;
pub fn delete_pending(conn: &rusqlite::Connection, id: &str) -> rusqlite::Result<()>;
pub fn cleanup_expired(conn: &rusqlite::Connection, now: i64, ttl_s: i64) -> rusqlite::Result<usize>;
```

- Arquivo: `<root>/.code-review-graph/refactors.db`; schema próprio criado na abertura, fora de
  `schema_v15.sql`; WAL; **não** toma `write.lock`; diretório já tem `.gitignore` com `*`.
- `refactor_id`: 8 hex aleatórios; colisão = nova tentativa.
- TTL = 600 s, relativo a `created_at`; `cleanup_expired` roda no início de `rename` e `apply`.

- [ ] **Step 1: Testes que falham** — `refactor_pending_test.rs`: salvar/carregar/apagar,
      `id` com 8 hex, expiração em 601 s e sobrevivência em 599 s, dois bancos diferentes
      (`graph.db` e `refactors.db`) coexistentes, `refactors.db` dentro de `.code-review-graph`.
- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_pending_test` → FAIL.
- [ ] **Step 3: Implementar** `pending.rs`.
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(refactor): pending previews in refactors.db`.

---

### Task 2: `rename` preview

**Files:**
- Create: `crates/codegraph-graph/src/refactor/rename.rs`
- Modify: `crates/codegraph-graph/src/refactor/mod.rs`, `crates/codegraph-graph/Cargo.toml`,
  `crates/codegraph-graph/src/graph_query/mod.rs`
- Test: `crates/codegraph-graph/tests/refactor_rename_test.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RenameEdit {
    pub file: String,
    pub line: i64,        // 1-based
    pub column: i64,      // 1-based, caractere
    pub site: String,
    pub confidence: String,
}
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RenamePreview {
    pub refactor_id: String,
    pub old_name: String,
    pub new_name: String,
    pub edits: Vec<RenameEdit>,
    pub stats: serde_json::Value, // high/medium/low, como o CRG
}
pub fn rename_preview(
    conn: &rusqlite::Connection,
    root: &std::path::Path,
    old_name: &str,
    new_name: &str,
) -> anyhow::Result<RenamePreview>;
impl GraphQuery {
    pub async fn rename_preview(&self, old_name: String, new_name: String)
        -> anyhow::Result<RenamePreview>;
}
```

- Alvo: `old_name` simples, `Classe.m` ou `qualified_name`, como no CRG (`refactor.py`).
- Python: tree-sitter-python no lugar de `ast`/`tokenize`; cobrir f-strings, `__all__`, imports
  com alias/relativos, reexportação de pacote e `import m; m.name` (casos de
  `../code-review-graph/tests/test_refactor.py`).
- JS/TS: tree-sitter, mesmos campos de declaração/escopo do CRG. Demais linguagens: só linhas
  que o grafo conhece, casamento de palavra inteira, como o CRG.
- Nunca editar dentro de string ou comentário; `column` aponta para o início do nome antigo.
- Preview guarda **todas** as edições; o recorte por `max_results` é só na resposta da ferramenta.

- [ ] **Step 1: Testes que falham** — portar os casos relevantes de `test_refactor.py` para
      fixtures Rust; incluir `unicode_columns_are_character_based`, `no_edit_inside_string_or_comment`,
      `simple_and_qualified_targets`, `stats_high_medium_low`, `preview_id_is_8_hex`.
- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_rename_test` → FAIL.
- [ ] **Step 3: Implementar** `rename.rs` + `GraphQuery::rename_preview` + `save_pending`.
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(refactor): rename preview with AST-aware sites`.

---

### Task 3: `apply_refactor`

**Files:**
- Modify: `crates/codegraph-graph/src/refactor/rename.rs` (ou criar `apply.rs`),
  `crates/codegraph-graph/src/graph_query/mod.rs`
- Test: `crates/codegraph-graph/tests/refactor_apply_test.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ApplyResult {
    pub status: String,
    pub applied: usize,
    pub would_modify: Vec<String>,
    pub diffs: Vec<String>,        // unificado, cabeçalho a/ e b/ como difflib
    pub truncated: bool,
}
pub fn apply_refactor(
    root: &std::path::Path,
    refactor_id: &str,
    dry_run: bool,
    max_diff_files: i64,
) -> anyhow::Result<ApplyResult>;
```

- Carregar preview, checar TTL (600 s) e apagar expirados; id desconhecido = erro do CRG.
- Cada caminho: canonicalizar e exigir que fique dentro da raiz canônica; symlink para fora = recusa.
- Antes de escrever, conferir que `line`/`column` ainda contém `old_name`; se mudou, recusar a
  edição (não aplicar às cegas). Escrever só a troca exata, por coluna de caractere.
- `dry_run`: nada é escrito, preview continua válido, devolve `would_modify` e `diffs` unificados.
- Teto de `max_diff_files` para `diffs` (padrão 25, teto 150) sem limitar as edições aplicadas.

- [ ] **Step 1: Testes que falham** — casos do CRG de `apply_refactor`: dry run, aplicação real,
      preview expirado, id desconhecido, arquivo alterado desde o preview, symlink fora da raiz,
      coluna com unicode, `max_diff_files` recortando só os diffs.
- [ ] **Step 2:** `cargo test -p codegraph-graph --test refactor_apply_test` → FAIL.
- [ ] **Step 3: Implementar.**
- [ ] **Step 4:** mesmo comando → PASS.
- [ ] **Step 5: Commit** `feat(refactor): apply_refactor with dry run and path safety`.

---

### Task 4: ferramenta MCP `apply_refactor`, modo `rename` e CLI

**Files:**
- Modify: `crates/codegraph-mcp-tools/src/graph_tool_schemas.rs` (schema `apply_refactor`;
  contagem em `test_tool_names` 33 → 34), `crates/codegraph-mcp-tools/src/graph_tool_executor.rs`
  (arm, `UNCACHED_TOOLS`, `execute_apply_refactor`, trocar o "not available yet" do plano 1 pelo
  preview real), `crates/codegraph-mcp-server/src/official_server.rs` (`#[tool] apply_refactor`),
  `crates/codegraph-mcp-server/src/refactor_cli.rs`, `crates/codegraph-mcp-server/tests/tool_cli_integration.rs`
- Test: `crates/codegraph-mcp-tools/tests/apply_refactor_tool_test.rs`

**Interfaces:**
- `refactor(mode=rename, old_name, new_name, repo_root, detail_level)` devolve
  `{status, summary, refactor_id, edits, stats, total, truncated}` no formato do CRG.
- `apply_refactor(refactor_id, repo_root, dry_run, max_diff_files)` devolve o `ApplyResult` do CRG.
- `codegraph refactor rename --old-name --new-name [--repo PATH]` persiste o preview e imprime o
  JSON; `codegraph tool run apply_refactor --params '{"refactor_id":"…"}'` aplica.
- `codegraph refactor` sem grafo: mensagem e exit 1, igual ao plano 1.

- [ ] **Step 1: Testes que falham** — `rename_response_matches_crg_shape`,
      `apply_dry_run_keeps_preview`, `apply_outside_root_is_rejected`,
      `tools_are_uncached`, `every_graph_tool_is_exposed_over_mcp`, caso novo de CLI.
- [ ] **Step 2:** `cargo test -p codegraph-mcp-tools --test apply_refactor_tool_test` → FAIL.
- [ ] **Step 3: Implementar** schema, executor, servidor e CLI.
- [ ] **Step 4:** `cargo test -p codegraph-mcp-tools && cargo test -p codegraph-mcp-server --lib
      --test tool_cli_integration` → PASS.
- [ ] **Step 5: Commit** `feat(refactor): apply_refactor tool and CLI`.

---

### Task 5: paridade, documentação e verificação final

**Files:**
- Modify: `scripts/parity/refactor/corpus/**`, `scripts/parity/refactor/crg_golden.py`,
  `scripts/parity/refactor/compare_refactor.py`, `crates/codegraph-graph/tests/refactor_golden.rs`,
  `docs/parity/refactor.md`, `docs/parity/mcp-inventory.md`, `CLAUDE.md`, `PLANO.md`, `STATUS.md`

- [ ] **Step 1: Goldens** — acrescentar `rename_preview` e `apply_refactor(dry_run=true)` aos
      goldens do CRG sobre o mesmo `graph.db` (`uv run --frozen --project ../code-review-graph`).
- [ ] **Step 2: Teste golden** — `cargo test -p codegraph-graph --test refactor_golden` → PASS;
      divergência = corrigir o port, não o golden.
- [ ] **Step 3: Comparador** — `python3 scripts/parity/refactor/compare_refactor.py <graph.db> <repo>`
      nos dois bancos reais (CRG e Rust); registrar em `docs/parity/refactor.md`.
- [ ] **Step 4: Docs** — inventário (28/30 com equivalente; 2 removidas por desenho), `CLAUDE.md`,
      `PLANO.md` (Fase 5: refactor fechado), `STATUS.md` (itens de refactor para ✅).
- [ ] **Step 5: Verificação final**

```bash
cargo fmt --all -- --check
cargo test -p codegraph-core -p codegraph-parser -p codegraph-graph \
  -p codegraph-mcp-tools -p codegraph-mcp-server
python3 scripts/parity/check_p1.py
```

- [ ] **Step 6: Commit** `test(refactor): rename/apply goldens and parity` e
      `docs: close refactor in PLANO, STATUS and inventory`.
