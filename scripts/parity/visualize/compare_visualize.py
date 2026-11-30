# ABOUTME: Parity check of `codegraph visualize` against code-review-graph on one real repository's graph.db.
# ABOUTME: Usage: python3 compare_visualize.py --repo <dir> [--seed-symbol X] [--codegraph BIN] [--crg-project DIR]
"""Compare the ``graphData`` payload of both tools' ``graph.html`` on the same database.

The repository's ``.code-review-graph/graph.db`` is copied twice into a temporary
directory, so neither tool reads (or touches) the live file:

* ``rust/repo/.code-review-graph/graph.db``: ``codegraph visualize rust/repo
  --data-dir rust/out`` (the Rust side always reads ``<repo>/.code-review-graph``);
* ``crg/graph.db``: ``code-review-graph visualize --repo <repo> --data-dir crg``
  (CRG reads ``graph.db`` from ``--data-dir``; ``--repo`` must be the real
  checkout, because CRG refuses a graph whose absolute paths name another root).

Four cases are run: ``--mode full``, ``--mode community``, ``--mode file`` and
``--mode full --seed-symbol X``. ``graphData`` is extracted from each page and
compared as parsed JSON after canonical ordering (nodes by ``qualified_name``,
edges by ``(kind, source, target, line, id)``, community members sorted, numbers
as floats), the same rules the golden tests use. The page around ``graphData``
is compared as bytes too. Wall time and peak RSS come from ``/usr/bin/time``.

Exit status: 0 when every case has 0 differences, 1 otherwise.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
GRAPH_DATA = re.compile(r"^var graphData = (.*);$", re.MULTILINE)
EDGE_KEY = ("kind", "source", "target", "line", "id")


def numbers_as_float(value):
    if isinstance(value, bool) or value is None or isinstance(value, str):
        return value
    if isinstance(value, (int, float)):
        return float(value)
    if isinstance(value, list):
        return [numbers_as_float(v) for v in value]
    return {k: numbers_as_float(v) for k, v in value.items()}


def sort_key(value) -> str:
    return json.dumps(value, sort_keys=True)


def canonical(payload: dict) -> dict:
    payload = numbers_as_float(payload)
    if isinstance(payload.get("nodes"), list):
        payload["nodes"].sort(key=lambda n: (sort_key(n.get("qualified_name")), sort_key(n)))
    if isinstance(payload.get("edges"), list):
        payload["edges"].sort(
            key=lambda e: tuple(sort_key(e.get(k)) for k in EDGE_KEY) + (sort_key(e),)
        )
    for community in payload.get("communities") or []:
        if isinstance(community.get("members"), list):
            community["members"].sort(key=sort_key)
    details = payload.get("community_details")
    if isinstance(details, dict):
        for key, detail in details.items():
            details[key] = canonical(detail)
    return payload


def diff(a, b, path="$", out=None, limit=10):
    """Collect up to ``limit`` differences as ``(path, rust, crg)`` triples (total count returned)."""
    out = [] if out is None else out
    count = 0
    if isinstance(a, dict) and isinstance(b, dict):
        for key in sorted(set(a) | set(b)):
            if key not in a or key not in b:
                count += 1
                if len(out) < limit:
                    out.append((f"{path}.{key}", a.get(key, "<missing>"), b.get(key, "<missing>")))
            else:
                count += diff(a[key], b[key], f"{path}.{key}", out, limit)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            count += 1
            if len(out) < limit:
                out.append((f"{path}.length", len(a), len(b)))
        for i, (x, y) in enumerate(zip(a, b)):
            count += diff(x, y, f"{path}[{i}]", out, limit)
    elif a != b:
        count += 1
        if len(out) < limit:
            out.append((path, a, b))
    return count


def short(value, width=140) -> str:
    text = json.dumps(value, sort_keys=True, ensure_ascii=False)
    return text if len(text) <= width else text[: width - 3] + "..."


def timed(cmd: list[str], cwd: Path) -> tuple[float, int]:
    """Run ``cmd`` under /usr/bin/time; returns (seconds, peak RSS KiB). Raises on failure."""
    with tempfile.NamedTemporaryFile("r", suffix=".time") as tf:
        proc = subprocess.run(
            ["/usr/bin/time", "-f", "%e %M", "-o", tf.name, *cmd],
            cwd=cwd,
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            sys.exit(f"command failed ({proc.returncode}): {' '.join(cmd)}\n{proc.stderr}")
        seconds, rss = tf.read().split()[-2:]
        return float(seconds), int(rss)


def split_page(html_path: Path) -> tuple[dict, str]:
    html = html_path.read_text(encoding="utf-8")
    match = GRAPH_DATA.search(html)
    if not match:
        sys.exit(f"no `var graphData = ...;` line in {html_path}")
    page = html[: match.start(1)] + "__GRAPH_DATA__" + html[match.end(1) :]
    return json.loads(match.group(1)), page


def run_case(name, extra, args, work: Path) -> int:
    case = work / name
    rust_repo = case / "rust" / "repo"
    (rust_repo / ".code-review-graph").mkdir(parents=True)
    shutil.copy2(args.db, rust_repo / ".code-review-graph" / "graph.db")
    rust_out = case / "rust" / "out"
    crg_dir = case / "crg"
    crg_dir.mkdir(parents=True)
    shutil.copy2(args.db, crg_dir / "graph.db")

    rust_cmd = [str(args.codegraph), "visualize", str(rust_repo), "--data-dir", str(rust_out), *extra]
    crg_cmd = [
        "uv", "run", "--frozen", "--project", str(args.crg_project),
        "code-review-graph", "visualize", "--repo", str(args.repo), "--data-dir", str(crg_dir), *extra,
    ]
    rust_s, rust_rss = timed(rust_cmd, args.repo)
    crg_s, crg_rss = timed(crg_cmd, args.repo)

    rust_html, crg_html = rust_out / "graph.html", crg_dir / "graph.html"
    rust_data, rust_page = split_page(rust_html)
    crg_data, crg_page = split_page(crg_html)
    found: list = []
    total = diff(canonical(rust_data), canonical(crg_data), "$", found)

    print(f"== {name}: {' '.join(extra)}")
    print(
        f"   nodes rust={len(rust_data.get('nodes', []))} crg={len(crg_data.get('nodes', []))}"
        f"  edges rust={len(rust_data.get('edges', []))} crg={len(crg_data.get('edges', []))}"
        f"  mode rust={rust_data.get('mode', 'full')} crg={crg_data.get('mode', 'full')}"
    )
    print(
        f"   time rust={rust_s:.2f}s ({rust_rss // 1024} MiB) crg={crg_s:.2f}s ({crg_rss // 1024} MiB)"
        f"  html rust={rust_html.stat().st_size} B crg={crg_html.stat().st_size} B"
    )
    print(f"   graphData differences: {total}")
    for path, a, b in found:
        print(f"     {path}\n       rust: {short(a)}\n       crg:  {short(b)}")
    page_equal = rust_page == crg_page
    print(f"   page outside graphData byte-equal: {page_equal}")
    return total + (0 if page_equal else 1)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", required=True, type=Path, help="Indexed repository root")
    parser.add_argument("--seed-symbol", help="Symbol for the seeded case (skipped when absent)")
    parser.add_argument("--codegraph", type=Path, help="codegraph binary (default: target/release, then debug)")
    parser.add_argument(
        "--crg-project", type=Path, default=ROOT.parent / "code-review-graph",
        help="code-review-graph source checkout (run with uv run --frozen)",
    )
    parser.add_argument("--keep", action="store_true", help="Keep the temporary directory")
    args = parser.parse_args()
    args.repo = args.repo.resolve()
    args.crg_project = args.crg_project.resolve()
    args.db = args.repo / ".code-review-graph" / "graph.db"
    if not args.db.is_file():
        sys.exit(f"no graph at {args.db}; run `codegraph build` first")
    if args.codegraph is None:
        release = ROOT / "target" / "release" / "codegraph"
        args.codegraph = release if release.exists() else ROOT / "target" / "debug" / "codegraph"
    args.codegraph = args.codegraph.resolve()
    print(f"repo={args.repo} db={os.path.getsize(args.db)} B codegraph={args.codegraph}")

    cases = [
        ("full", ["--mode", "full"]),
        ("community", ["--mode", "community"]),
        ("file", ["--mode", "file"]),
    ]
    if args.seed_symbol:
        cases.append(("seed", ["--mode", "full", "--seed-symbol", args.seed_symbol]))

    work = Path(tempfile.mkdtemp(prefix="cgviz-parity."))
    try:
        failures = sum(run_case(name, extra, args, work) for name, extra in cases)
    finally:
        if args.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work)
    print(f"total differences: {failures}")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
