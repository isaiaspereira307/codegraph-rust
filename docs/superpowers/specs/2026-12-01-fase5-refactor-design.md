# Refactor e apply_refactor (Fase 5) — design

## Intenção

Paridade com o code-review-graph v2.4.0: portar `refactor_tool` e `apply_refactor_tool`
(`../code-review-graph/code_review_graph/refactor.py`, 2745 linhas, e
`tools/refactor_tools.py`), as 2 ferramentas MCP relevantes que ainda faltam no inventário
(`docs/parity/mcp-inventory.md`). O motivo é paridade, não um uso específico: o resultado
precisa bater com o do CRG sobre o mesmo `graph.db`.

## Metas

- Ferramenta MCP/CLI `refactor` com os 3 modos do CRG, mesmos parâmetros (`mode`, `old_name`,
  `new_name`, `kind`, `file_pattern`, `repo_root`, `max_results` padrão 50 com teto 150,
  `detail_level` `standard|minimal`) e mesmo formato de resposta (`status`, `summary`, `total`,
  `truncated`, campos por modo, projeções `minimal`):
  - `dead_code`: port de `find_dead_code` (Function/Class sem callers, testes, importadores nem
    referências; exceções de entry point, decorators de framework, bases de ORM/Pydantic/CDK,
    sufixos CDK, mocks em teste, avisos de dispatch dinâmico).
  - `suggest`: port de `suggest_refactorings` (`remove` a partir do dead code; `move` para
    função de uma comunidade chamada só por outra).
  - `rename`: port de `rename_preview` (alvo por nome, `Classe.m` ou `qualified_name`; uma edição
    por ocorrência com `file`, `line`, `column` 1-based, `site`, `confidence`; `stats`
    high/medium/low; `refactor_id` de 8 hex).
- Ferramenta MCP/CLI `apply_refactor(refactor_id, repo_root, dry_run, max_diff_files)`: expira
  em 600 s, recusa caminho cujo local real fica fora da raiz, troca exata por
  coluna, `dry_run` devolve `would_modify` e `diffs` unificados (teto 25/150) e mantém o
  preview válido.
- Subcomando `codegraph refactor rename|dead_code|suggest` com `--old-name`, `--new-name`,
  `--kind`, `--path`, `--repo`, como o CLI do CRG.
- Paridade medida contra o CRG sobre o mesmo `graph.db` (fixtures do CRG e este repo), como
  `scripts/parity/wiki/compare_wiki.py` faz para a wiki.

## Não-metas / anti-metas

- Sem `_hints` nas respostas (nenhuma ferramenta Rust as emite).
- Nenhuma outra ferramenta muda de resultado; o refactor só lê o grafo e as fontes.
- Anti-meta: `apply_refactor` escrever fora da raiz do repositório, ou editar texto dentro de
  string/comentário, ou um nome que só contém o antigo. Isso é falha mesmo que a contagem bata.
- Anti-meta: `apply_refactor` aplicar um preview cujo arquivo mudou de forma que a coluna não
  aponta mais para o nome antigo; nesse caso a edição é recusada, não aplicada às cegas.

## Abordagens

Decisão 1, onde mora o preview pendente:

- A. Memória do processo, como o CRG. Só o servidor MCP aplica; `codegraph tool run
  apply_refactor` nunca acharia o preview (cada `tool run` é um processo novo).
- **B. Tabela `cg_pending_refactors` no SQLite (escolhida pelo usuário).** MCP e CLI aplicam;
  TTL de 600 s; diverge do CRG só internamente, resposta JSON igual.
  - **B1 (escolhida pelo usuário): arquivo próprio `.code-review-graph/refactors.db`**, não o
    `graph.db`. Não toma o `write.lock` do indexer (o `rename` não espera nem falha durante um
    `codegraph index`) e não muda o `data_version` do `graph.db` (o cache das outras ferramentas
    fica intacto; o refactor continua só lendo o grafo). Coberto pelo `.gitignore` (`*`) que o
    store já grava no diretório. Schema próprio, criado na abertura, fora do `schema_v15.sql`.
  - B2 (descartada): tabela dentro do `graph.db`, com espera por lock e `status: "contended"`.

Decisão 2, divisão do trabalho:

- **A. Dois planos (escolhida pelo usuário).** Plano 1: `dead_code` e `suggest` (só grafo),
  mais o esqueleto da ferramenta `refactor` e do subcomando. Plano 2: `rename`, a tabela de
  pendentes e `apply_refactor`.
- B. Um plano só (~20 tasks); descartado porque um problema no meio deixa nada pronto.

## Decisões minhas (o usuário pode corrigir)

- Nomes Rust sem sufixo `_tool`, como as demais: `refactor` e `apply_refactor`.
- `repo_root`: aceito só se a forma canônica for a raiz do projeto servido; outro repositório dá
  erro citando que `repo_root` por chamada é do item multi-repo da Fase 5. Quando esse item
  entrar, passa a abrir o store do repositório pedido.
- Symlinks: `apply_refactor` recusa todo caminho cujo local real (canônico) fica fora da raiz.
  O CRG aceita arquivos de pastas seguidas por symlink (`followed_files`); o indexer Rust não
  segue links, então esses arquivos não existem no grafo. Divergência documentada.
- Paridade medida sobre `graph.db` construído pelo CRG (testa só o port). Diferenças que
  aparecem com `graph.db` construído pelo Rust vêm do indexer: ficam documentadas, sem correção
  nesta fase.
- `refactor` e `apply_refactor` fora do cache LRU do executor (`UNCACHED_TOOLS` ou equivalente):
  cada `rename` gera um `refactor_id` novo, e `apply` tem efeito colateral.
- No CLI, um preview de `codegraph refactor rename` persiste e pode ser aplicado depois por
  `codegraph tool run apply_refactor` (no CRG morre com o processo). Consequência da opção B.
- Lógica em `codegraph-graph` (módulo `refactor/` ao lado de `analysis/`), porque precisa do
  grafo e das fontes; o executor e o servidor só despacham. Escrita em disco do `apply` fica no
  mesmo módulo, chamada só pela ferramenta `apply_refactor`.
- Reusar o que a Fase 4 já portou do `flows.py` (`matches_entry_name`, `has_framework_decorator`
  em `analysis/flows/entry.rs`) e `is_test_file` do parser, tornando-os públicos onde preciso,
  em vez de duplicar.
- Python no `rename`: tree-sitter-python no lugar de `ast`/`tokenize`. Alvo: mesmos resultados
  nos casos cobertos por `../code-review-graph/tests/test_refactor.py` (f-strings, `__all__`,
  imports com alias, relativos, reexportação de pacote, `import m; m.name`). Divergências
  restantes vão documentadas.
- JS/TS no `rename`: tree-sitter, mesma tabela de campos de declaração e escopos do CRG.
  Demais linguagens: só as linhas que o grafo conhece, com casamento de palavra inteira, como o
  CRG.
- Expiração lida no `apply` e limpeza dos expirados a cada `refactor rename`/`apply`, como o
  `_cleanup_expired` do CRG. `refactor_id` aleatório de 8 hex.
- O preview guarda todas as edições; só a resposta é truncada por `max_results`.
- Testes: portar os casos de `test_refactor.py` relevantes para cada modo como testes Rust sobre
  fixtures, mais um comparador de paridade em `scripts/parity/refactor/`.

## Fica para o construtor

- Ordem exata das exceções do dead code e da ordenação das listas (seguir o CRG linha a linha).
- Forma do diff unificado (mesmo cabeçalho `a/`/`b/` do `difflib` do CRG).
- Quais fixtures do CRG e cenários deste repo entram no comparador.
- Atualizar `docs/parity/mcp-inventory.md`, `CLAUDE.md` (lista de ferramentas), a referência
  embutida do `get_docs_section`, se citar o refactor, e o `PLANO.md`.
