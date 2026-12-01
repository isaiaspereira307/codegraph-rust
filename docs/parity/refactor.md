# Paridade do refactor: dead_code, suggest, rename e apply_refactor

Port do `refactor.py` do CRG v2.4.0. Datas: dead_code/suggest em 2026-12-01 (plano 1),
rename/apply em 2026-12-01 (plano 2, `docs/superpowers/plans/2026-12-01-fase5-refactor-2-rename-apply.md`).

## O que é comparado

- **Goldens** (`scripts/parity/refactor/crg_golden.py` →
  `crates/codegraph-graph/tests/refactor_golden.rs`): o CRG roda
  `find_dead_code`/`suggest_refactorings` sobre o corpus de dead-code e
  `rename_preview`/`apply_refactor(dry_run=True)` sobre o corpus de rename
  (`scripts/parity/refactor/rename_corpus`, Python + TS: alias, re-export com `__all__`,
  `import m; m.name`, f-string, string/comentário, unicode, barrel TS). O `graph.db` do CRG é
  commitado em `tests/fixtures/refactor/rename/graph.db` e o teste o materializa em
  `rename/repo/.code-review-graph/` (pasta gitignored). Os 8 alvos cobrem nome simples com
  vários candidatos, `path::Symbol`, método, chamada em f-string, re-export e not-found.
  Randomização (`refactor_id`, `created_at`) é normalizada; caminhos absolutos viram `REPO/…`.
- **Repositório real** (`scripts/parity/refactor/compare_refactor.py`): o mesmo `graph.db`
  (construído pelo CRG) alimenta `find_dead_code`/`suggest_refactorings`/`rename_preview` do
  CRG e a CLI/ferramentas do Rust.

## Resultados (2026-12-01, CRG 2.4.0 fonte via `uv run --frozen`)

- **Fixture rename**: 8/8 alvos idênticos (lista, ordem, campos, coluna em caracteres) e o
  resultado do `apply_refactor(dry_run=true)` idêntico campo a campo, com o texto dos diffs
  unificados **byte a byte** (o `difflib.SequenceMatcher`/`unified_diff` do CPython foi
  portado e validado contra o Python em 500 casos aleatórios, incluindo autojunk).
- **Fixture dead-code**: `corpus_golden_matches_crg` verde.
- **Este repositório** (staging sem `target/`, CRG build: 435 arquivos, 5706 nós, 68646
  arestas): `dead_code` 738 = 738 (0 divergentes, mesma ordem), `suggest` 775 = 775, renames
  `rename_preview` (5 edits) e `crates/codegraph-core/src/types.rs::canonical_file_key`
  (10 edits) idênticos; alvos inexistentes respondem igual nos dois.

```bash
uv run --frozen --project ../code-review-graph python scripts/parity/refactor/crg_golden.py
cargo test -p codegraph-graph --test refactor_golden
rsync -a --exclude target --exclude .git --exclude .code-review-graph ./ /tmp/opencode/crg-self/
uv run --frozen --project ../code-review-graph code-review-graph build --repo /tmp/opencode/crg-self
uv run --frozen --project ../code-review-graph python scripts/parity/refactor/compare_refactor.py \
  /tmp/opencode/crg-self/.code-review-graph/graph.db /tmp/opencode/crg-self \
  --codegraph target/debug/codegraph --rename rename_preview \
  --rename "crates/codegraph-core/src/types.rs::canonical_file_key"
```

## Divergências documentadas

1. **tree-sitter no lugar de `ast`/`tokenize`** (plano): a coluna da definição vem do campo
   `name` da árvore; `global`/`nonlocal` registram a posição real do identificador; f-strings
   funcionam em qualquer versão; nomes de keyword-argument contam no fallback léxico (como no
   tokenize do CRG).
2. **Preview em `refactors.db`** (decisão B1 do spec) em vez do dict em memória do CRG: a
   resposta da ferramenta é idêntica; `codegraph refactor apply` existe no CLI (o CRG só
   aplica pela tool) e `codegraph tool run apply_refactor` aplica um preview criado por outro
   processo — consequência intencional da decisão B.
3. **`_followed_edit_files` do CRG não existe**: o indexer Rust não segue symlinks, então não
   há arquivos "seguidos" a poupar; a checagem de caminho recusa qualquer caminho canônico
   fora da raiz.
4. **Resolução de módulos JS/TS do rename**: só specifiers relativos (caminho exato,
   extensões, `.js`→`.ts`, `index.*`). Sem tsconfig aliases/npm workspaces no rename (o
   parser Rust os cobre para imports; o scan do rename usa resolução própria).
5. **`receiver_evidence_admits` reduzido**: porte de `claimed_endpoint`/`_same_owner` e dos
   bindings `module`/`class`; o maquinário `_receiver_backed_candidates` do CRG (candidatos
   por `receiver_scopes` encadeados) foi simplificado às regras de candidato único.
6. **Sem `_hints`** em nenhuma ferramenta Rust (decisão do spec).
7. **Corte de `max_diff_files` na camada da ferramenta**: o executor pede o mapa completo à
   graph layer (cap `i64::MAX`) e corta com `diffs_total`/`diffs_truncated`, como a tool do
   CRG; a extensão Rust `truncated` do struct não aparece na resposta.
8. **`OVERRIDES`** não é gerado nem seguido (o CRG não emite; medido em
   `docs/parity/analysis-heritage.md`).
