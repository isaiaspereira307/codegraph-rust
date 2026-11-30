# Paridade do `visualize` (Fase 5)

`codegraph visualize` é o port do `code-review-graph visualize` (CRG v2.4.0, `bbdda4b`). Plano:
`docs/superpowers/plans/2026-11-30-fase5-visualizacao.md`; ledger
`.superpowers/sdd/2026-11-30-fase5-visualizacao/progress.md`.

A paridade é medida em duas camadas, sempre com os dois lados lendo **o mesmo `graph.db`**, o que
isola o port das diferenças de parser:

1. **Goldens** (`scripts/parity/visualize/crg_golden.py`): as funções do CRG rodam sobre a fixture
   `crates/codegraph-graph/tests/fixtures/visualize/graph.db` e os testes Rust comparam
   (`visualize_test`, 32 testes; `visualize_cli`, 22 testes). Payload completo, agregação
   `community`/`file`, vizinhança (símbolo, glob, flow, caminho, orçamento, erros) e os exports
   `json`/`graphml`/`cypher`/`obsidian` (os três últimos byte a byte).
2. **Repo real** (`scripts/parity/visualize/compare_visualize.py`, abaixo).

## Comparação em repo real

```bash
cargo build --release -p codegraph-mcp-server --bin codegraph
codegraph build .                     # este repo
TMPDIR=<scratch> python3 scripts/parity/visualize/compare_visualize.py --repo . --seed-symbol resolve_auto_mode
# ../code-review-graph: copiado para uma pasta temporária (rsync sem .venv/.code-review-graph)
# e indexado lá com `codegraph build .`, para não escrever na árvore do CRG.
python3 scripts/parity/visualize/compare_visualize.py --repo <copia-do-crg> --seed-symbol export_graph_data
```

O script copia o `graph.db` para dois diretórios (o Rust lê `<repo>/.code-review-graph/graph.db`
de um repo falso; o CRG lê `--data-dir/graph.db` com `--repo` apontando para o checkout real,
porque ele recusa um banco cujos caminhos absolutos são de outra raiz), roda os dois `visualize`,
extrai a linha `var graphData = …;` dos dois `graph.html` e compara os valores JSON canonizados
(nós por `qualified_name`; arestas por `(kind, source, target, line, id)`; membros de comunidade
ordenados; números como float). O resto da página (sem o `graphData`) é comparado em bytes.
Saída 0 só com 0 diferenças.

Medido em 2026-11-30, binário release de `5abf5bf`, CRG da fonte (`uv run --frozen --project
../code-review-graph`), WSL2. Tempo e RSS de pico via `/usr/bin/time -f "%e %M"`; o tempo do CRG
inclui ~0,09 s de partida do `uv`/Python.

### Este repo (4490 nós, 55651 arestas, 381 flows, 200 comunidades; `graph.db` 133 MB)

| Caso | Nós | Arestas | Diferenças `graphData` | Resto da página | Rust | CRG | HTML Rust | HTML CRG |
|---|---|---|---|---|---|---|---|---|
| `--mode full` | 4490 | 24948 | **0** | igual | 0,34 s, 153 MiB | 0,81 s, 166 MiB | 14,6 MB | 15,2 MB |
| `--mode community` | 201 | 920 | **0** | igual | 1,04 s, 177 MiB | 1,18 s, 166 MiB | 7,8 MB | 8,1 MB |
| `--mode file` | 333 | 2614 | **0** | igual | 0,28 s, 114 MiB | 0,59 s, 166 MiB | 1,3 MB | 1,4 MB |
| `--seed-symbol resolve_auto_mode` | 33 | 86 | **0** | igual | 0,29 s, 107 MiB | 0,22 s, 45 MiB | 131 KB | 134 KB |

### `../code-review-graph` (cópia; 12556 nós, 127034 arestas, 218 flows, 252 comunidades; 349 MB)

| Caso | Nós | Arestas | Diferenças `graphData` | Resto da página | Rust | CRG | HTML Rust | HTML CRG |
|---|---|---|---|---|---|---|---|---|
| `--mode full` | 12556 | 78923 | **0** | igual | 0,95 s, 486 MiB | 1,69 s, 412 MiB | 62,6 MB | 64,2 MB |
| `--mode community` | 253 | 1121 | **0** | igual | 4,70 s, 616 MiB | 4,54 s, 380 MiB | 42,7 MB | 43,8 MB |
| `--mode file` | 458 | 4878 | **0** | igual | 1,04 s, 331 MiB | 1,84 s, 380 MiB | 4,5 MB | 4,6 MB |
| `--seed-symbol export_graph_data` | 1500 | 11104 | **0** | igual | 1,56 s, 325 MiB | 1,62 s, 176 MiB | 9,3 MB | 9,5 MB |

O caso com seed no repo do CRG bate no teto padrão (`--max-nodes 1500`): os dois cortam os mesmos
nós. O `d3.v7.min.js` (273 KB) é gravado ao lado do HTML nos dois lados e não entra nos tamanhos.

O HTML do Rust é 2–4% menor só pela serialização: `serde_json` grava o payload compacto e com
chaves ordenadas (`{"a":1}`), o `json.dumps` do CRG usa `", "`/`": "` e ordem de inserção. O
navegador recebe os mesmos valores; por isso a comparação é sobre o JSON parseado.

### Custo da vista com seed (Ruling R10)

O CRG lê só a vizinhança do seed (leitura dirigida no SQLite). O port monta o payload completo e
depois extrai a vizinhança, com a mesma saída. Neste repo, 3 repetições (min–max):

| Comando | Rust | CRG |
|---|---|---|
| `--mode full` | 0,34–0,36 s, 154 MiB | 0,70–0,71 s, 167 MiB |
| `--seed-symbol resolve_auto_mode` (depth 2) | 0,31–0,32 s, 107 MiB | 0,23–0,25 s, 46 MiB |
| `--seed-symbol resolve_auto_mode --depth 1` | 0,32–0,34 s, 107 MiB | 0,22 s, 40 MiB |

Ou seja, a vista com seed custa no Rust quase o mesmo que a vista completa (≈ 0,3 s e ≈ 110 MiB
neste repo, independentemente de `--depth`), contra ≈ 0,13–0,15 s líquidos do CRG. Cresce linear
com o grafo (1,56 s e 325 MiB no repo do CRG, 12,5k nós). Aceitável na escala medida; portar a
leitura dirigida fica para quando um repo grande pedir.

## Checagem no navegador

Feita em 2026-11-30 (Chrome no Windows, via WSL, binário release, este repo com 4490 nós), com
`codegraph visualize . --serve` e `http://localhost:8765/graph.html`:

| Caso | Resultado |
|---|---|
| Padrão (`auto` → `community`, 4490 nós > 3000) | Grafo agregado desenha (201 comunidades); zoom pela roda muda o `transform`; duplo clique numa comunidade (`src-file`, 359 membros) entra nela com "Viewing community … Click Back to return" e o botão "Back to Overview"; 0 erros no console. |
| `--seed-symbol render_html --depth 2` | Vizinhança desenha; a busca por `render_html` lista "Function render_html" nos resultados; 0 erros no console. |
| `--path-from run --path-to render_html` | Caminho de 4 nós destacado, banner "hop 1 of 2 · 665 of 1500 loaded · 4490 in repo · path: 4 nodes (undirected) · trimmed to 1500 nodes"; `run` é ambíguo e aparece "+1 more" nas seeds; 0 erros no console. |

Ressalva: a aba de automação ficou em segundo plano (~3 fps de `requestAnimationFrame`), e o
overlay "Laying out graph…" do template completo só some no `end` da simulação D3, que não chegou
em 150 s. A página do CRG gerada do mesmo banco (`code-review-graph visualize --seed-symbol
render_html`) fica igual nessa aba, então é efeito do ambiente, não do port; para testar a busca e
o caminho o overlay foi escondido à mão. Numa aba em primeiro plano o overlay não foi observado.

## Divergências conhecidas

`--data-dir` passou a ser igual ao CRG em 2026-11-30: o banco é lido de `<data-dir>/graph.db` e a
página e os exports são gravados ali; sem banco lá, sai com `visualize: no graph at …` e exit 1 sem
criar o diretório.

Nenhuma afeta o `graphData` nos casos medidos acima. Todas foram aceitas nas revisões das Tasks
1–6:

- **`--seed-changed`** segue o `get_changed_files` do CRG (`git_changes::changed_paths_with_untracked`,
  2026-11-30): diff contra a base com os dois caminhos de um rename, mais os não rastreados;
  base que o git não resolve ou diff vazio caem no `git status --untracked-files=all`; base
  malformada, `git` ausente ou fora de um repo dão lista vazia (`No changed files against <base>;
  nothing to seed.`, exit 0). Só git (o CRG também lê SVN), e os arquivos que o `install` do CRG
  gravou não são excluídos dos não rastreados. Desde então o `SqliteGraphStore` grava o
  `.gitignore` (`*`) do diretório do banco, como o CRG, para o `graph.db` não virar seed.
- **Raiz do repo** não é procurada subindo diretórios como o `find_repo_root` do CRG: é o `PATH`/
  `--repo` dado ou o diretório atual (igual aos outros subcomandos do Rust).
- **`--serve`** não imprime `Server stopped.` ao sair com Ctrl+C. Serve só `graph.html`,
  `graph.data.js` e `d3.v7.min.js`, em `127.0.0.1:8765`, e confere o cabeçalho `Host` (o CRG serve
  o diretório inteiro, incluindo `graph.db`): mais restrito de propósito. `HEAD` responde 405 (o
  `SimpleHTTPRequestHandler` do CRG serve `HEAD`).
- **`--format obsidian`** não apaga nada no diretório do vault, igual ao CRG (o texto do plano
  dizia o contrário e estava errado): páginas de nós que sumiram ficam lá.
- **Unicode fora do ASCII** em títulos/slugs do obsidian: o `py_title` usa maiúscula, não
  titlecase (`ß` vira `SS`, o Python dá `Ss`; idem `ǆ`, `ﬁ`), e o slug mantém marcas combinantes
  que o `\w` do Python descarta. Sem caso desses nos repos medidos.
- **Coesão nula** de comunidade imprime `0.00`; o CRG quebra (`TypeError` ao formatar `None`).
- **Flow inexistente** (`--seed-flow`): a mensagem manda rodar `codegraph build`, não
  `code-review-graph postprocess`.
- **`--format svg`** é recusado com `visualize: …` e exit 2 (o CRG precisa do matplotlib).
- **Slugs do obsidian** são limitados a 100 caracteres, não bytes: um nome longo não ASCII pode passar de NAME_MAX (255 bytes) e fazer a exportação falhar, igual ao CRG.
- **Bytes do HTML**: payload compacto e com chaves ordenadas (ver acima); o template em volta é
  byte a byte igual.
