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
from code_review_graph.refactor import find_dead_code, rename_preview, suggest_refactorings


def run_codegraph(bin_path: Path, repo: Path, db: Path, mode: str) -> dict:
    cmd = [str(bin_path), "refactor", mode, "--repo", str(repo), "--data-dir", str(db.parent)]
    out = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


def run_codegraph_rename(
    bin_path: Path, repo: Path, db: Path, old_name: str, new_name: str
) -> dict | None:
    """`codegraph refactor rename` over the Rust graph; None when not found."""
    cmd = [
        str(bin_path),
        "refactor",
        "rename",
        "--old-name",
        old_name,
        "--new-name",
        new_name,
        "--repo",
        str(repo),
        "--data-dir",
        str(db.parent),
    ]
    out = subprocess.run(cmd, capture_output=True, text=True)
    if out.returncode != 0:
        return None
    payload = json.loads(out.stdout)
    return payload.get("result", payload)


def compare_rename(
    bin_path: Path, repo: Path, db: Path, targets: list[tuple[str, str]]
) -> bool:
    """CRG rename_preview vs `codegraph refactor rename` on the same graph.

    Random fields (refactor_id, created_at) are normalized away; paths are
    reported relative to the repository. Returns parity.
    """
    store = GraphStore(db)
    try:
        crg = {}
        for old_name, new_name in targets:
            preview = rename_preview(store, old_name, new_name)
            if preview is None:
                crg[old_name] = None
                continue
            preview = dict(preview)
            preview.pop("refactor_id")
            preview.pop("created_at")
            crg[old_name] = preview
    finally:
        store.close()

    rust = {}
    for old_name, new_name in targets:
        result = run_codegraph_rename(bin_path, repo, db, old_name, new_name)
        if result is None or result.get("status") == "not_found":
            rust[old_name] = None
            continue
        # Keep only the preview fields the CRG's rename_preview function
        # returns; the Rust tool response adds status/summary/total/truncated.
        rust[old_name] = {
            k: v
            for k, v in result.items()
            if k in ("type", "old_name", "new_name", "qualified_name", "edits", "stats")
        }

    ok = True
    for old_name, _ in targets:
        crg_value, rust_value = crg.get(old_name), rust.get(old_name)
        if json.dumps(crg_value, sort_keys=True) != json.dumps(rust_value, sort_keys=True):
            ok = False
            print(f"RENAME DIVERGES {old_name}:")
            print("  CRG ", json.dumps(crg_value, sort_keys=True)[:300])
            print("  RUST", json.dumps(rust_value, sort_keys=True)[:300])
        else:
            count = len(crg_value["edits"]) if crg_value else 0
            print(f"rename {old_name}: identical ({count} edits)")
    return ok


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("db")
    ap.add_argument("repo")
    ap.add_argument("--codegraph", default="target/debug/codegraph")
    ap.add_argument(
        "--rename",
        action="append",
        default=[],
        metavar="OLD[:NEW]",
        help="also compare a rename_preview target (repeatable)",
    )
    args = ap.parse_args()
    db = Path(args.db)
    # The CRG computes `relative_path` with `Path(file).relative_to(root)`,
    # which needs the root resolved; a relative cwd-rooted path makes every
    # relative_path fall back to the absolute file path.
    repo = Path(args.repo).resolve()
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
    ok3 = True
    if args.rename:
        targets = []
        for spec in args.rename:
            # A qualified target (`path::Symbol`) is a single name: `:` cannot
            # separate OLD from NEW inside it, so only a plain name may carry
            # an explicit NEW.
            if "::" in spec:
                targets.append((spec, f"renamed_{spec.replace('.', '_').replace('/', '_').replace(':', '_')}"))
                continue
            old_name, _, new_name = spec.partition(":")
            targets.append((old_name, new_name or f"renamed_{old_name.replace('.', '_')}"))
        ok3 = compare_rename(bin_path, repo, db, targets)
    return 0 if ok1 and ok2 and ok3 else 1


if __name__ == "__main__":
    raise SystemExit(main())
