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

from code_review_graph.refactor import (
    apply_refactor,
    find_dead_code,
    rename_preview,
    suggest_refactorings,
)
from code_review_graph.graph import GraphStore

ROOT = Path(__file__).resolve().parents[3]
CRG = ROOT.parent / "code-review-graph"
FIXTURE = ROOT / "crates/codegraph-graph/tests/fixtures/refactor"
VIS_FIXTURE = ROOT / "crates/codegraph-graph/tests/fixtures/visualize/graph.db"
RENAME_CORPUS = ROOT / "scripts/parity/refactor/rename_corpus"
RENAME_FIXTURE = FIXTURE / "rename"

# Rename targets over the rename corpus: bare name with several candidates
# (first by file/line wins), path-qualified, method, f-string caller, package
# re-export alias, and TS exports/barrel. New names all differ from old ones.
RENAME_TARGETS = [
    ("helper", "renamed_helper"),
    ("app.py::helper", "renamed_app_helper"),
    ("Widget.render", "show"),
    ("used", "used_fn"),
    ("util_helper", "renamed_util_helper"),
    ("live", "stay_live"),
    ("lib.ts::helper", "ts_helper"),
    ("localCount", "totalCount"),
]
APPLY_TARGET = "Widget.render"


def build_corpus_db() -> tuple[Path, Path]:
    """Build the CRG graph for the dead-code corpus at a fixed location.

    The tmp prefix is part of every node path in the built graph and in the
    golden, so a random one would churn the tracked corpus.json on every run.
    """
    tmp = Path(tempfile.gettempdir()) / "crg-refactor-corpus"
    if tmp.exists():
        shutil.rmtree(tmp)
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


def build_rename_repo() -> tuple[Path, Path]:
    """Copy the rename corpus into the committed fixture and build the CRG graph there.

    The built graph also lands at ``RENAME_FIXTURE / "graph.db"`` so it can be
    committed: ``.code-review-graph/`` inside the repo is gitignored.
    """
    repo = RENAME_FIXTURE / "repo"
    if repo.exists():
        shutil.rmtree(repo)
    shutil.copytree(RENAME_CORPUS, repo)
    subprocess.run(
        ["uv", "run", "--frozen", "--project", str(CRG), "code-review-graph", "build", "--repo", str(repo)],
        check=True,
        cwd=ROOT,
    )
    db = repo / ".code-review-graph" / "graph.db"
    shutil.copy2(db, RENAME_FIXTURE / "graph.db")
    return repo, db


def strip_repo_prefix(repo: Path, value: str) -> str:
    return value.replace(str(repo), "REPO")


def normalize_preview(repo: Path, preview: dict | None) -> dict | None:
    if preview is None:
        return None
    out = json.loads(json.dumps(preview))
    out["refactor_id"] = "REFID"
    out["created_at"] = 0
    for edit in out.get("edits", []):
        edit["file"] = strip_repo_prefix(repo, edit["file"])
    return out


def normalize_apply(repo: Path, result: dict) -> dict:
    out = json.loads(json.dumps(result))
    if isinstance(out.get("diffs"), dict):
        out["diffs"] = {
            strip_repo_prefix(repo, k): strip_repo_prefix(repo, v)
            for k, v in out["diffs"].items()
        }
    if isinstance(out.get("diffs"), list):
        out["diffs"] = [strip_repo_prefix(repo, d) for d in out["diffs"]]
    for key in ("would_modify", "files_modified"):
        if key in out:
            out[key] = [strip_repo_prefix(repo, f) for f in out[key]]
    return out


def dump_rename(store: GraphStore, repo_root: Path) -> dict:
    previews: dict[str, dict | None] = {}
    for old_name, new_name in RENAME_TARGETS:
        preview = rename_preview(store, old_name, new_name)
        previews[old_name] = normalize_preview(repo_root, preview)

    apply_result = None
    raw_apply_preview = rename_preview(store, APPLY_TARGET, "show")
    if raw_apply_preview is not None:
        apply_result = normalize_apply(
            repo_root,
            apply_refactor(raw_apply_preview["refactor_id"], repo_root, dry_run=True),
        )
    else:
        previews[APPLY_TARGET] = None
    return {"targets": previews, "apply": {"target": APPLY_TARGET, "result": apply_result}}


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

    RENAME_FIXTURE.mkdir(parents=True, exist_ok=True)
    rename_repo, rename_db = build_rename_repo()
    rename_store = GraphStore(rename_db)
    try:
        (RENAME_FIXTURE / "rename.json").write_text(
            json.dumps(dump_rename(rename_store, rename_repo), indent=2, sort_keys=True) + "\n"
        )
    finally:
        rename_store.close()
    print(f"wrote {FIXTURE}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
