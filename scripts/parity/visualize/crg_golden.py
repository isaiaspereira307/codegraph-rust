# ABOUTME: Runs code-review-graph's visualize functions and exporters on a graph.db and writes golden files.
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

from code_review_graph.exports import (
    export_graphml,
    export_json,
    export_neo4j_cypher,
    export_obsidian_vault,
)
from code_review_graph.graph import GraphStore
from code_review_graph.visualization import _aggregate_community, _aggregate_file, export_graph_data


# Seeds of the fixture (its files were indexed under /tmp/cgviz.SVKXpt, stored absolute).
ROOT = "/tmp/cgviz.SVKXpt"
CORE = f"{ROOT}/python/app/core.py"
SYMBOL = f"{CORE}::Base.run"

# Seeded views, written to nb_<case>.json as export_graph_data(store, **kwargs).
NEIGHBOURHOOD_CASES: dict[str, dict] = {
    "symbol_d1": {"seed_symbols": [SYMBOL], "depth": 1},
    "symbol_d2": {"seed_symbols": [SYMBOL], "depth": 2, "render_depth": 1},
    "file_glob": {"seed_files": [f"{ROOT}/python/app/*.py"]},
    # The flow of highest criticality, by name.
    "flow": {"seed_flow": "main"},
    # A directed route of three hops (CALLS, CALLS, INHERITS).
    "path": {
        "path_from": f"{ROOT}/python/tests/test_core.py::TestChild.setUp",
        "path_to": f"{CORE}::Base",
    },
    # The same pair reversed: only the undirected fallback connects them.
    "path_undirected": {
        "path_from": f"{CORE}::Base",
        "path_to": f"{ROOT}/python/tests/test_core.py::TestChild.setUp",
    },
    # `decorated` has no CALLS/IMPORTS_FROM/INHERITS edge: no route either way.
    "path_none": {
        "path_from": f"{ROOT}/rust-imports/app/src/main.rs::main",
        "path_to": f"{CORE}::decorated",
    },
    # Outer hops trimmed (truncated), then a seed set larger than the cap (seeds_dropped).
    "budget": {"seed_symbols": [SYMBOL], "depth": 2, "render_depth": 1, "max_nodes": 5},
    "budget_seeds": {"seed_files": [f"{ROOT}/python/app/*.py"], "max_nodes": 5},
    # A bare name with several matches, and a file::name suffix.
    "bare_name": {"seed_symbols": ["build", "core.py::inner"]},
    "mixed": {"seed_symbols": ["inner"], "seed_flow": "outer", "depth": 0},
}

# Arguments export_graph_data rejects, written to nb_errors.json as {case: str(exc)}.
ERROR_CASES: dict[str, dict] = {
    "missing_symbol": {"seed_symbols": ["no_such_symbol"]},
    "missing_file": {"seed_files": ["nope/*.py"]},
    "missing_flow": {"seed_flow": "zzz_no_flow"},
    "path_from_only": {"path_from": SYMBOL},
    "negative_depth": {"seed_symbols": [SYMBOL], "depth": -1},
    "zero_max_nodes": {"seed_symbols": [SYMBOL], "max_nodes": 0},
    "render_depth_past_depth": {"seed_symbols": [SYMBOL], "depth": 1, "render_depth": 2},
    # Validated without seeds too.
    "unseeded_zero_max_nodes": {"max_nodes": 0},
    "unseeded_path_to_only": {"path_to": SYMBOL},
    "path_over_budget": {
        "path_from": f"{ROOT}/python/tests/test_core.py::TestChild.setUp",
        "path_to": f"{CORE}::Base",
        "max_nodes": 2,
    },
}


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
            for case, kwargs in NEIGHBOURHOOD_CASES.items():
                write_json(out_dir, f"nb_{case}.json", export_graph_data(store, **kwargs))
            errors = {}
            for case, kwargs in ERROR_CASES.items():
                try:
                    export_graph_data(store, **kwargs)
                except ValueError as exc:  # SeedResolutionError is a ValueError
                    errors[case] = str(exc)
                else:
                    raise SystemExit(f"error case {case!r} did not raise")
            write_json(out_dir, "nb_errors.json", errors)
            # The arguments themselves, so the Rust tests build the very same specs.
            write_json(
                out_dir, "nb_cases.json",
                {"views": NEIGHBOURHOOD_CASES, "errors": ERROR_CASES},
            )
            # The --format exports, written exactly as the CRG writes them.
            export_json(store, out_dir / "export.json")
            export_graphml(store, out_dir / "export.graphml")
            export_neo4j_cypher(store, out_dir / "export.cypher")
            vault = out_dir / "obsidian"
            # The exporter never deletes, so start from an empty vault.
            shutil.rmtree(vault, ignore_errors=True)
            export_obsidian_vault(store, vault)
        finally:
            store.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
