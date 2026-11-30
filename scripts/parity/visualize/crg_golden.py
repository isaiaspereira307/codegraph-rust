# ABOUTME: Runs code-review-graph's visualize functions on a graph.db and writes golden JSON files.
# ABOUTME: Usage: uv run --frozen --project ../code-review-graph python crg_golden.py <graph.db> <out-dir>
"""Golden outputs for the Rust port of ``code-review-graph visualize``.

The Rust tests in ``crates/codegraph-graph/tests/visualize_test.rs`` compare against
these files, so both sides read the very same ``graph.db`` and parser differences
do not matter.

How the fixture ``crates/codegraph-graph/tests/fixtures/visualize/graph.db`` was made
(from the codegraph-rust root, post-process ``full``)::

    cargo build -p codegraph-mcp-server --bin codegraph
    T=$(mktemp -d -t cgviz.XXXXXX)
    cp -r scripts/parity/probes/python scripts/parity/probes/rust-imports "$T"/
    find "$T" -name __pycache__ -prune -exec rm -rf {} \\;
    find "$T" -name target -prune -exec rm -rf {} \\;
    (cd "$T" && "$OLDPWD"/target/debug/codegraph build .)
    sqlite3 "$T"/.code-review-graph/graph.db \\
        'PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE; VACUUM;'
    cp "$T"/.code-review-graph/graph.db crates/codegraph-graph/tests/fixtures/visualize/graph.db

Regenerate the goldens with::

    uv run --frozen --project ../code-review-graph python scripts/parity/visualize/crg_golden.py \\
        crates/codegraph-graph/tests/fixtures/visualize/graph.db \\
        crates/codegraph-graph/tests/fixtures/visualize/golden
"""
import json
import shutil
import sys
import tempfile
from pathlib import Path

from code_review_graph.graph import GraphStore
from code_review_graph.visualization import _aggregate_community, _aggregate_file, export_graph_data


def write_json(out_dir: Path, name: str, data: object) -> None:
    text = json.dumps(data, sort_keys=True, default=str, indent=1)
    (out_dir / name).write_text(text + "\n", encoding="utf-8")


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    source = Path(sys.argv[1])
    out_dir = Path(sys.argv[2])
    out_dir.mkdir(parents=True, exist_ok=True)
    # Work on a copy: opening the store may switch the journal mode or add WAL files.
    with tempfile.TemporaryDirectory() as tmp:
        db = Path(tmp) / "graph.db"
        shutil.copyfile(source, db)
        store = GraphStore(db)
        try:
            full = export_graph_data(store)
            write_json(out_dir, "full.json", full)
            write_json(out_dir, "community.json", _aggregate_community(full))
            write_json(out_dir, "file.json", _aggregate_file(full))
        finally:
            store.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
