# ABOUTME: Runs code-review-graph's generate_wiki on the visualize fixture graph.db and writes the pages as goldens.
# ABOUTME: Usage: uv run --frozen --project ../code-review-graph python scripts/parity/wiki/crg_golden.py [graph.db] [out-dir]
"""Golden wiki pages for the Rust port of ``code-review-graph wiki``.

The Rust tests in ``crates/codegraph-mcp-tools/tests/wiki_golden.rs`` compare against
these files; both sides read the very same ``graph.db``.

Regenerate from the codegraph-rust root::

    uv run --frozen --project ../code-review-graph python scripts/parity/wiki/crg_golden.py
"""
import shutil
import sys
import tempfile
from pathlib import Path

from code_review_graph.graph import GraphStore
from code_review_graph.wiki import generate_wiki

DEFAULT_DB = "crates/codegraph-graph/tests/fixtures/visualize/graph.db"
DEFAULT_OUT = "crates/codegraph-mcp-tools/tests/fixtures/wiki"


def main() -> None:
    db = Path(sys.argv[1] if len(sys.argv) > 1 else DEFAULT_DB)
    out = Path(sys.argv[2] if len(sys.argv) > 2 else DEFAULT_OUT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp_db = Path(tmp) / "graph.db"
        shutil.copy(db, tmp_db)
        store = GraphStore(tmp_db)
        wiki_dir = Path(tmp) / "wiki"
        result = generate_wiki(store, wiki_dir, force=True)
        store.close()
        out.mkdir(parents=True, exist_ok=True)
        for old in out.glob("*.md"):
            old.unlink()
        for page in sorted(wiki_dir.glob("*.md")):
            shutil.copy(page, out / page.name)
    print(result)


if __name__ == "__main__":
    main()
