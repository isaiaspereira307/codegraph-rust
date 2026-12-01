# Paridade do `wiki` (Fase 5)

`codegraph wiki`, `generate_wiki`, `get_wiki_page` e `get_docs_section` são o port de
`code_review_graph/wiki.py` e `tools/docs.py` (CRG `bbdda4b`). Plano:
`docs/superpowers/plans/2026-12-01-fase5-wiki.md`; ledger `.superpowers/sdd/2026-12-01-fase5-wiki/`.

Como na visualização, os dois lados leem **o mesmo `graph.db`**, o que isola o port das diferenças
de parser e de comunidades.

1. **Goldens** (`crates/codegraph-mcp-tools/tests/wiki_golden.rs`): as funções do CRG geram as
   páginas da fixture `visualize` e o teste Rust compara byte a byte (páginas, índice e contagens
   `pages_generated`/`pages_updated`/`pages_unchanged`).
2. **Repo real** (`scripts/parity/wiki/compare_wiki.py`, abaixo).

## Comparação em repo real

```bash
cargo build -p codegraph-mcp-server --bin codegraph
codegraph build .                                   # este repo
python3 scripts/parity/wiki/compare_wiki.py --repo .
```

O script copia o `graph.db` para duas pastas temporárias, roda `codegraph wiki --repo . --data-dir A`
e `uv run --frozen --project ../code-review-graph code-review-graph wiki --repo . --data-dir B`,
compara as duas árvores `wiki/` arquivo a arquivo (bytes) e roda o Rust uma segunda vez (tudo deve
sair `unchanged`). Sai com 0 só quando as árvores são idênticas. O CRG recusa um banco cujos caminhos
absolutos são de outra raiz, por isso `--repo` é o checkout real.

Resultado (2026-12-01, este repo, build debug do Rust):

| | Rust | CRG |
|---|---|---|
| páginas (comunidades + `index.md`) | 203 | 203 |
| saída | `203 new, 0 updated, 0 unchanged` | idêntica |
| tempo | 5,73 s (debug) | 0,93 s |
| arquivos só de um lado | 0 | 0 |
| arquivos com bytes diferentes | 0 | 0 |

Segunda execução do Rust sem `--force`: `0 new, 0 updated, 203 unchanged`. Não houve divergência de
ordem em `list_flows` nem em `list_communities` neste banco; o desempate `f.id ASC` do Rust só
atua onde o SQL do CRG não define ordem. O tempo é de build debug (sem LTO); não foi medido em
release.

## `get_wiki_page` e `get_docs_section`

Decisões que divergem do CRG de propósito:

- **Ordem do casamento parcial**: o CRG percorre `iterdir()` (ordem do sistema de arquivos); o Rust
  ordena os nomes e usa o primeiro `*.md` cujo nome contém o slug.
- **Confinamento**: o slug, o nome exato e o casamento parcial só leem arquivos cujo caminho
  canônico fica dentro de `wiki/`; um symlink para fora, `../graph.db` ou um caminho absoluto
  retornam `not_found`. O CRG aplica a guarda só ao nome exato.
- **`max_chars`**: contado em caracteres Unicode, padrão 20000, teto 80000; `< 1` é erro.
- **`get_docs_section`**: procura `docs/LLM-OPTIMIZED-REFERENCE.md` do projeto e depois a referência
  embutida (`crates/codegraph-mcp-tools/src/docs_reference.md`, reescrita para o `codegraph`).
  Seções: `usage`, `review-delta`, `review-pr`, `commands`, `legal`, `watch`, `languages`,
  `troubleshooting`; `embeddings` some porque os embeddings foram removidos por desenho.
- Nenhuma das duas ferramentas usa o cache do executor: leem arquivos que o marcador do banco não
  acompanha.
