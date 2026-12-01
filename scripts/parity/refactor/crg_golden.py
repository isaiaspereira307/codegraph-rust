# ABOUTME: Runs code-review-graph refactor functions on fixture graph.db files and writes golden JSON.
# ABOUTME: Usage: uv run --frozen --project ../code-review-graph python scripts/parity/refactor/crg_golden.py
"""Golden outputs for the Rust port of CRG refactor dead_code/suggest."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from code_review_graph.refactor import find_dead_code, suggest_refactorings
from code_review_graph.graph import GraphStore

ROOT = Path(__file__).resolve().parents[3]
CRG = ROOT.parent / "code-review-graph"
FIXTURE = ROOT / "crates/codegraph-graph/tests/fixtures/refactor"
VIS_FIXTURE = ROOT / "crates/codegraph-graph/tests/fixtures/visualize/graph.db"


def build_corpus_db() -> tuple[Path, Path]:
    tmp = Path(tempfile.mkdtemp(prefix="crg-refactor-"))
    corpus = ROOT / "scripts/parity/refactor/corpus"
    repo = tmp / "repo"
    shutil.copytree(corpus, repo)
    subprocess.run(
        ["uv", "run", "--frozen", "--project", str(CRG), "code-review-graph", "build", "--repo", str(repo)],
        check=True,
        cwd=ROOT,
    )
    return repo, repo / ".code-review-graph" / "graph.db"


def dump(store: GraphStore, repo_root: Path) -> dict:
    dead = find_dead_code(store, kind=None, file_pattern=None, root=repo_root)
    suggest = suggest_refactorings(store)
    return {"dead_code": dead, "suggest": suggest}


def main() -> int:
    FIXTURE.mkdir(parents=True, exist_ok=True)
    repo, db = build_corpus_db()
    shutil.copy2(db, FIXTURE / "graph.db")
    store = GraphStore(FIXTURE / "graph.db")
    try:
        (FIXTURE / "corpus.json").write_text(json.dumps(dump(store, repo), indent=2, sort_keys=True) + "\n")
    finally:
        store.close()

    if VIS_FIXTURE.exists():
        vstore = GraphStore(VIS_FIXTURE)
        try:
            (FIXTURE / "visualize.json").write_text(
                json.dumps(dump(vstore, Path("/tmp/cgviz.SVKXpt")), indent=2, sort_keys=True) + "\n"
            )
        finally:
            vstore.close()
    print(f"wrote {FIXTURE}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
