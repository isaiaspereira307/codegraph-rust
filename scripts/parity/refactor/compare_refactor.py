# ABOUTME: Compares CRG refactor outputs with codegraph refactor CLI on the same graph.db.
# ABOUTME: Usage: python3 scripts/parity/refactor/compare_refactor.py <graph.db> <repo-root> [--codegraph BIN]
"""Parity report for refactor dead_code/suggest."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

from code_review_graph.graph import GraphStore
from code_review_graph.refactor import find_dead_code, suggest_refactorings


def run_codegraph(bin_path: Path, repo: Path, db: Path, mode: str) -> dict:
    cmd = [str(bin_path), "refactor", mode, "--repo", str(repo), "--data-dir", str(db.parent)]
    out = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("db")
    ap.add_argument("repo")
    ap.add_argument("--codegraph", default="target/debug/codegraph")
    args = ap.parse_args()
    db = Path(args.db)
    repo = Path(args.repo)
    bin_path = Path(args.codegraph)

    store = GraphStore(db)
    try:
        crg_dead = find_dead_code(store, root=repo)
        crg_suggest = suggest_refactorings(store)
    finally:
        store.close()

    rust_dead = run_codegraph(bin_path, repo, db, "dead_code")
    rust_suggest = run_codegraph(bin_path, repo, db, "suggest")

    def compare(name, crg, rust):
        crg_set = {json.dumps(x, sort_keys=True) for x in crg}
        rust_set = {json.dumps(x, sort_keys=True) for x in rust}
        only_crg = crg_set - rust_set
        only_rust = rust_set - crg_set
        order_diff = crg != rust and not only_crg and not only_rust
        print(f"{name}: crg={len(crg)} rust={len(rust)} only_crg={len(only_crg)} only_rust={len(only_rust)} order_diff={order_diff}")
        for item in list(only_crg)[:5]:
            print("  CRG_ONLY", item[:200])
        for item in list(only_rust)[:5]:
            print("  RUST_ONLY", item[:200])
        return not only_crg and not only_rust and not order_diff

    ok1 = compare("dead_code", crg_dead, rust_dead.get("dead_code", []))
    ok2 = compare("suggest", crg_suggest, rust_suggest.get("suggestions", []))
    return 0 if ok1 and ok2 else 1


if __name__ == "__main__":
    raise SystemExit(main())
