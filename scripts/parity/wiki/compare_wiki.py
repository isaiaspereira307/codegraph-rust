# ABOUTME: Parity check of `codegraph wiki` against code-review-graph on one real repository's graph.db.
# ABOUTME: Usage: python3 compare_wiki.py --repo <dir> [--codegraph BIN] [--crg-project DIR]
"""Generate the wiki with both tools from the same database and ``diff -r`` the trees.

The repository's ``.code-review-graph/graph.db`` is copied into two temporary data
directories, so neither tool reads (or touches) the live file:

* ``rust/graph.db``: ``codegraph wiki --repo <repo> --data-dir rust``;
* ``crg/graph.db``: ``code-review-graph wiki --repo <repo> --data-dir crg`` (``--repo``
  must be the real checkout, because CRG refuses a graph whose absolute paths name
  another root).

Each tool writes ``<data-dir>/wiki``. A second Rust run (no ``--force``) must report every
page unchanged. Wall time comes from ``/usr/bin/time``.

Exit status: 0 when the trees are byte-identical, 1 otherwise.
"""
import argparse
import filecmp
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]


def timed(cmd: list[str], cwd: Path) -> tuple[float, str]:
    start = time.monotonic()
    done = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    elapsed = time.monotonic() - start
    if done.returncode != 0:
        sys.exit(f"command failed ({done.returncode}): {' '.join(cmd)}\n{done.stderr}")
    return elapsed, done.stdout


def tree(root: Path) -> dict[str, Path]:
    return {str(p.relative_to(root)): p for p in sorted(root.rglob("*")) if p.is_file()}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", required=True, type=Path, help="Indexed repository root")
    parser.add_argument("--codegraph", type=Path, help="codegraph binary (default: target/release, then debug)")
    parser.add_argument(
        "--crg-project", type=Path, default=ROOT.parent / "code-review-graph",
        help="code-review-graph source checkout (run with uv run --frozen)",
    )
    args = parser.parse_args()
    repo = args.repo.resolve()
    db = repo / ".code-review-graph" / "graph.db"
    if not db.is_file():
        sys.exit(f"{db} not found: run `codegraph build` first")
    binary = args.codegraph
    if binary is None:
        binary = next((p for p in (ROOT / "target/release/codegraph", ROOT / "target/debug/codegraph") if p.is_file()), None)
        if binary is None:
            sys.exit("no codegraph binary found; build one or pass --codegraph")

    with tempfile.TemporaryDirectory(prefix="cgwiki.") as tmp:
        tmp = Path(tmp)
        rust_dir, crg_dir = tmp / "rust", tmp / "crg"
        for d in (rust_dir, crg_dir):
            d.mkdir()
            shutil.copy2(db, d / "graph.db")
        rust_s, rust_out = timed([str(binary), "wiki", "--repo", str(repo), "--data-dir", str(rust_dir)], repo)
        crg_s, crg_out = timed(
            ["uv", "run", "--frozen", "--project", str(args.crg_project), "code-review-graph",
             "wiki", "--repo", str(repo), "--data-dir", str(crg_dir)], repo)
        _, again = timed([str(binary), "wiki", "--repo", str(repo), "--data-dir", str(rust_dir)], repo)

        rust_files, crg_files = tree(rust_dir / "wiki"), tree(crg_dir / "wiki")
        only_rust = sorted(set(rust_files) - set(crg_files))
        only_crg = sorted(set(crg_files) - set(rust_files))
        different = [
            n for n in sorted(set(rust_files) & set(crg_files))
            if not filecmp.cmp(rust_files[n], crg_files[n], shallow=False)
        ]
        print(f"rust: {rust_out.splitlines()[0]}")
        print(f"crg:  {crg_out.strip().splitlines()[0] if crg_out.strip() else '(no output)'}")
        print(f"rerun: {again.splitlines()[0]}")
        print(f"files rust={len(rust_files)} crg={len(crg_files)}")
        print(f"time rust={rust_s:.2f}s crg={crg_s:.2f}s")
        print(f"only in rust: {only_rust[:10]}  only in crg: {only_crg[:10]}  differing: {len(different)}")
        for name in different[:5]:
            print(f"  differs: {name}")
        ok = not (only_rust or only_crg or different)
        print("IDENTICAL" if ok else "DIFFERENT")
        return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
