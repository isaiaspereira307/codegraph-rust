// ABOUTME: Seeded k-hop neighbourhood views and path-between-symbols queries over a visualize payload.
// ABOUTME: Port of code-review-graph's neighbourhood.py (NeighbourhoodSpec, seed resolution, hops, budget).

//! A hop is any edge that is not containment (`CONTAINS` is structural): otherwise the
//! file of a seed would be one hop away and every sibling two hops away. Containing
//! `File` nodes are still attached to the payload, at the hop of their closest member,
//! because the renderer clusters and collapses on `CONTAINS`.
//!
//! Where the Python iterates a `set` and the order can show, this port orders by
//! qualified name (byte order, which equals Python's code-point `sorted`).

use super::{DEFAULT_DEPTH, DEFAULT_MAX_NODES, DEFAULT_RENDER_DEPTH, VisualizeError};
use crate::analysis::sanitize_name;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

/// Structural containment: rendered, never traversed for hop counting.
pub const STRUCTURAL_EDGE_KINDS: &[&str] = &["CONTAINS"];
/// Edge kinds the path-between-two-symbols query walks.
pub const PATH_EDGE_KINDS: &[&str] = &["CALLS", "IMPORTS_FROM", "INHERITS"];
/// A path search gives up (finds no path) after visiting this many nodes.
pub const MAX_PATH_VISITS: usize = 2_000_000;

/// What part of the graph a visualize export covers. With no seed it covers everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourhoodSpec {
    /// Symbol queries (qualified name, `file::name` suffix or bare name).
    pub seed_symbols: Vec<String>,
    /// File path queries (exact, path suffix or fnmatch pattern); each seeds its
    /// File node and direct members.
    pub seed_files: Vec<String>,
    /// Execution flow name or id; every node on it becomes a seed.
    pub seed_flow: Option<String>,
    /// Start symbol of a shortest-path query.
    pub path_from: Option<String>,
    /// End symbol of a shortest-path query.
    pub path_to: Option<String>,
    /// Hops of context to include around the seeds.
    pub depth: usize,
    /// Hops drawn before the user expands on click (`None`: `min(1, depth)`).
    pub render_depth: Option<usize>,
    /// Hard cap on payload nodes. The outermost hop is trimmed first, and the seed
    /// set itself once the outer hops are gone.
    pub max_nodes: usize,
}

impl Default for NeighbourhoodSpec {
    fn default() -> Self {
        Self {
            seed_symbols: Vec::new(),
            seed_files: Vec::new(),
            seed_flow: None,
            path_from: None,
            path_to: None,
            depth: DEFAULT_DEPTH,
            render_depth: None,
            max_nodes: DEFAULT_MAX_NODES,
        }
    }
}

/// Python truthiness of an optional string.
fn given(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|v| !v.is_empty())
}

fn invalid(message: impl Into<String>) -> VisualizeError {
    VisualizeError::InvalidArgs(message.into())
}

fn unresolved(message: impl Into<String>) -> VisualizeError {
    VisualizeError::SeedResolution(message.into())
}

impl NeighbourhoodSpec {
    /// True when any seed was supplied, i.e. this is a neighbourhood view.
    pub fn is_active(&self) -> bool {
        !self.seed_symbols.is_empty()
            || !self.seed_files.is_empty()
            || given(&self.seed_flow)
            || given(&self.path_from)
            || given(&self.path_to)
    }

    /// Hops drawn before the user expands.
    pub fn effective_render_depth(&self) -> usize {
        match self.render_depth {
            None => DEFAULT_RENDER_DEPTH.min(self.depth),
            Some(render_depth) => render_depth.min(self.depth),
        }
    }

    /// Reject contradictory arguments, with the CRG's messages. Returns a copy of the spec.
    ///
    /// The CRG's negative `depth`/`render-depth` checks have no counterpart: `usize`
    /// cannot hold a negative value.
    pub fn validate(&self) -> Result<Self, VisualizeError> {
        if self.path_from.is_none() != self.path_to.is_none() {
            return Err(invalid("--path-from and --path-to must be given together"));
        }
        if let Some(render_depth) = self.render_depth
            && render_depth > self.depth
        {
            // Drawing hop 3 of a payload that stops at hop 2 asks for nodes never exported.
            return Err(invalid(format!(
                "render-depth {render_depth} exceeds depth {depth}; the payload stops at hop {depth}",
                depth = self.depth
            )));
        }
        if self.max_nodes < 1 {
            return Err(invalid(format!(
                "max-nodes must be >= 1, got {}",
                self.max_nodes
            )));
        }
        Ok(self.clone())
    }
}

/// The neighbourhood summary `generate_html` reports (`report.update`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedReport {
    pub seeds: usize,
    pub seeds_requested: usize,
    pub seeds_dropped: usize,
    pub truncated: bool,
    pub max_nodes: usize,
    pub node_count: usize,
}

/// The seed summary of a payload. Without a `neighbourhood` block the counts are 0
/// and `max_nodes` is [`DEFAULT_MAX_NODES`] (the CRG's default argument).
pub fn seed_report(payload: &Value) -> SeedReport {
    let block = payload.get("neighbourhood");
    let count = |key: &str, default: usize| {
        block
            .and_then(|b| b.get(key))
            .and_then(Value::as_u64)
            .map_or(default, |n| n as usize)
    };
    SeedReport {
        seeds: block
            .and_then(|b| b.get("seeds"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        seeds_requested: count("seeds_requested", 0),
        seeds_dropped: count("seeds_dropped", 0),
        truncated: block
            .and_then(|b| b.get("truncated"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_nodes: count("max_nodes", DEFAULT_MAX_NODES),
        node_count: payload
            .get("nodes")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
    }
}

// ---------------------------------------------------------------------------
// Small Python equivalents
// ---------------------------------------------------------------------------

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn items<'a>(data: &'a Value, key: &str) -> &'a [Value] {
    data.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Python `repr(str)`. Control characters are escaped; other non-printable Unicode
/// (format characters and the like) is not, which only matters for odd names.
fn py_repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else {
                    out.push_str(&format!("\\u{code:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python `str()` of a JSON scalar.
fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(other) => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Adjacency and traversal
// ---------------------------------------------------------------------------

/// Neighbours per qualified name, sorted so every walk is deterministic.
type Adjacency<'a> = HashMap<&'a str, BTreeSet<&'a str>>;

/// `build_adjacency`: edges restricted to `kinds` (all when `None`) minus `exclude`.
fn build_adjacency<'a>(
    edges: &'a [Value],
    kinds: Option<&[&str]>,
    exclude: &[&str],
    directed: bool,
) -> Adjacency<'a> {
    let mut adjacency: Adjacency = HashMap::new();
    for edge in edges {
        let kind = str_of(edge, "kind");
        if kinds.is_some_and(|k| !k.contains(&kind)) || exclude.contains(&kind) {
            continue;
        }
        let source = str_of(edge, "source");
        let target = str_of(edge, "target");
        if source.is_empty() || target.is_empty() {
            continue;
        }
        adjacency.entry(source).or_default().insert(target);
        let back = adjacency.entry(target).or_default();
        if !directed {
            back.insert(source);
        }
    }
    adjacency
}

/// `hop_distances`: breadth-first hop distance from `seeds`, capped at `depth`.
fn hop_distances<'a>(
    adjacency: &Adjacency<'a>,
    seeds: &[&'a str],
    depth: usize,
) -> HashMap<&'a str, usize> {
    let mut hops: HashMap<&str, usize> = HashMap::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    for &seed in seeds {
        if hops.insert(seed, 0).is_none() {
            queue.push_back(seed);
        }
    }
    while let Some(current) = queue.pop_front() {
        let distance = hops[current];
        if distance >= depth {
            continue;
        }
        for &neighbour in adjacency.get(current).into_iter().flatten() {
            if !hops.contains_key(neighbour) {
                hops.insert(neighbour, distance + 1);
                queue.push_back(neighbour);
            }
        }
    }
    hops
}

/// `shortest_path`: directed route through [`PATH_EDGE_KINDS`] first, then undirected.
/// Returns `(path, directed)`; the path is empty when the two are not connected.
fn shortest_path(edges: &[Value], source: &str, target: &str) -> (Vec<String>, bool) {
    if source == target {
        return (vec![source.to_string()], true);
    }
    let directed = build_adjacency(edges, Some(PATH_EDGE_KINDS), &[], true);
    let path = bfs_path(&directed, source, target);
    if !path.is_empty() {
        return (path, true);
    }
    let undirected = build_adjacency(edges, Some(PATH_EDGE_KINDS), &[], false);
    (bfs_path(&undirected, source, target), false)
}

/// `_bfs_path`: neighbours in sorted order, at most [`MAX_PATH_VISITS`] visits.
fn bfs_path(adjacency: &Adjacency, source: &str, target: &str) -> Vec<String> {
    if !adjacency.contains_key(source) || !adjacency.contains_key(target) {
        return Vec::new();
    }
    let mut previous: HashMap<&str, Option<&str>> = HashMap::from([(source, None)]);
    let mut queue: VecDeque<&str> = VecDeque::from([source]);
    let mut visits = 0usize;
    while let Some(current) = queue.pop_front() {
        visits += 1;
        if visits > MAX_PATH_VISITS {
            return Vec::new();
        }
        if current == target {
            let mut path = vec![current.to_string()];
            let mut at = current;
            while let Some(Some(before)) = previous.get(at) {
                path.push(before.to_string());
                at = before;
            }
            path.reverse();
            return path;
        }
        for &neighbour in adjacency.get(current).into_iter().flatten() {
            if !previous.contains_key(neighbour) {
                previous.insert(neighbour, Some(current));
                queue.push_back(neighbour);
            }
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// Seed resolution
// ---------------------------------------------------------------------------

/// `_normalise_path`: forward slashes, trimmed, no leading `./` or `/`.
fn normalise_path(value: &str) -> String {
    let cleaned = value.replace('\\', "/");
    let mut cleaned = cleaned.trim();
    while let Some(rest) = cleaned.strip_prefix("./") {
        cleaned = rest;
    }
    cleaned.trim_start_matches('/').to_string()
}

/// `resolve_symbol`: qualified names for a symbol query, best match first.
fn resolve_symbol(nodes: &[Value], query: &str) -> Result<Vec<String>, VisualizeError> {
    let by_qn: HashSet<&str> = nodes.iter().map(|n| str_of(n, "qualified_name")).collect();
    if by_qn.contains(query) {
        return Ok(vec![query.to_string()]);
    }
    let normalised = normalise_path(query);
    if by_qn.contains(normalised.as_str()) {
        return Ok(vec![normalised]);
    }
    let qualified_suffix = format!("::{query}");
    let path_suffix = format!("/{normalised}");
    let mut suffix_matches: Vec<String> = by_qn
        .iter()
        .filter(|qn| qn.ends_with(&qualified_suffix) || qn.ends_with(&path_suffix))
        .map(|qn| qn.to_string())
        .collect();
    if !suffix_matches.is_empty() {
        suffix_matches.sort();
        return Ok(suffix_matches);
    }
    let mut name_matches: Vec<String> = nodes
        .iter()
        .filter(|n| n.get("name").and_then(Value::as_str) == Some(query))
        .map(|n| str_of(n, "qualified_name").to_string())
        .collect();
    if !name_matches.is_empty() {
        name_matches.sort();
        return Ok(name_matches);
    }
    Err(unresolved(format!(
        "no node in the graph matches symbol {}; pass a qualified name such as 'pkg/mod.py::func'",
        py_repr(&sanitize_name(query))
    )))
}

/// Python's `fnmatch.fnmatchcase` (POSIX `fnmatch` does not fold case), as a regex.
///
/// Not a shell glob: `*` and `?` also match `/`, `**` is just `*`, `{a,b}` is literal
/// text and an unclosed `[` is a literal bracket. A port of `fnmatch._translate`
/// (Python 3.13), including its handling of ranges inside `[...]`. `None` means the
/// pattern can never match.
fn fnmatch_regex(pattern: &str) -> Option<Regex> {
    let p: Vec<char> = pattern.chars().collect();
    let n = p.len();
    let mut out = String::from("(?s)\\A");
    let mut last_was_star = false;
    let mut i = 0;
    while i < n {
        let c = p[i];
        i += 1;
        if c == '*' {
            if !last_was_star {
                out.push_str(".*");
            }
            last_was_star = true;
            continue;
        }
        last_was_star = false;
        match c {
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if j < n && p[j] == '!' {
                    j += 1;
                }
                if j < n && p[j] == ']' {
                    j += 1;
                }
                while j < n && p[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    out.push_str("\\[");
                } else {
                    let stuff = fnmatch_class(&p, i, j);
                    i = j + 1;
                    if stuff.is_empty() {
                        return None; // `(?!)`: an empty range never matches.
                    }
                    out.push_str(&rust_class(&stuff));
                }
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push_str("\\z");
    Regex::new(&out).ok()
}

/// The body of the Python regex class `fnmatch._translate` builds for `p[i..j]`,
/// escapes included (`\\`, `\-`, `\&`, `\~`, `\|`).
fn fnmatch_class(p: &[char], start: usize, j: usize) -> Vec<char> {
    let text = |from: usize, to: usize| -> Vec<char> { p[from.min(to)..to].to_vec() };
    let escape = |chunk: &[char], hyphens: bool| -> Vec<char> {
        let mut escaped = Vec::with_capacity(chunk.len());
        for &c in chunk {
            if c == '\\' || (hyphens && c == '-') {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        escaped
    };
    let stuff = text(start, j);
    let mut body = if !stuff.contains(&'-') {
        escape(&stuff, false)
    } else {
        let mut chunks: Vec<Vec<char>> = Vec::new();
        let mut i = start;
        let mut k = if p[i] == '!' { i + 2 } else { i + 1 };
        // `pat.find('-', k, j)`, then the next search starts past the range end.
        while let Some(found) = (k..j).find(|&x| p[x] == '-') {
            chunks.push(text(i, found));
            i = found + 1;
            k = found + 3;
        }
        let chunk = text(i, j);
        if !chunk.is_empty() {
            chunks.push(chunk);
        } else if let Some(last) = chunks.last_mut() {
            last.push('-');
        }
        // Remove empty ranges (`z-a`), which are invalid in a regex.
        for k in (1..chunks.len()).rev() {
            let (Some(&end), Some(&begin)) = (chunks[k - 1].last(), chunks[k].first()) else {
                continue;
            };
            if end > begin {
                let tail: Vec<char> = chunks[k][1..].to_vec();
                chunks[k - 1].pop();
                chunks[k - 1].extend(tail);
                chunks.remove(k);
            }
        }
        let mut joined = Vec::new();
        for (index, chunk) in chunks.iter().enumerate() {
            if index > 0 {
                joined.push('-');
            }
            joined.extend(escape(chunk, true));
        }
        joined
    };
    // Escape set operations (&&, ~~ and ||).
    let mut escaped = Vec::with_capacity(body.len());
    for c in body.drain(..) {
        if matches!(c, '&' | '~' | '|') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// A Python regex class body (from [`fnmatch_class`]) as a Rust regex class.
fn rust_class(stuff: &[char]) -> String {
    if stuff == ['!'] {
        return ".".into(); // A negated empty range matches any character.
    }
    let (negated, body): (bool, &[char]) = match stuff.first() {
        Some('!') => (true, &stuff[1..]),
        _ => (false, stuff),
    };
    // Atoms: `\x` is the literal x; an unescaped `-` between two atoms makes a range.
    let mut atoms: Vec<(char, bool)> = Vec::new(); // (char, is_range_operator)
    let mut chars = body.iter().copied();
    while let Some(c) = chars.next() {
        match c {
            '\\' => atoms.push((chars.next().unwrap_or('\\'), false)),
            '-' => atoms.push(('-', true)),
            c => atoms.push((c, false)),
        }
    }
    let hex = |c: char| format!("\\x{{{:x}}}", c as u32);
    let mut out = String::from(if negated { "[^" } else { "[" });
    let mut index = 0;
    while index < atoms.len() {
        let (c, _) = atoms[index];
        let is_range = atoms.get(index + 1).is_some_and(|a| a.1) && index + 2 < atoms.len();
        if is_range {
            let (end, _) = atoms[index + 2];
            out.push_str(&format!("{}-{}", hex(c), hex(end)));
            index += 3;
        } else {
            out.push_str(&hex(c));
            index += 1;
        }
    }
    out.push(']');
    out
}

/// `resolve_files`: the matched files' nodes (File and direct members), sorted.
fn resolve_files(nodes: &[Value], patterns: &[String]) -> Result<Vec<String>, VisualizeError> {
    let file_paths: BTreeSet<&str> = nodes
        .iter()
        .map(|n| str_of(n, "file_path"))
        .filter(|fp| !fp.is_empty())
        .collect();
    let mut matched: HashSet<&str> = HashSet::new();
    for pattern in patterns {
        let normalised = normalise_path(pattern);
        if normalised.is_empty() {
            continue;
        }
        let glob = fnmatch_regex(&normalised);
        let suffix = format!("/{normalised}");
        for &file_path in &file_paths {
            let candidate = normalise_path(file_path);
            if candidate == normalised
                || candidate.ends_with(&suffix)
                || glob.as_ref().is_some_and(|g| g.is_match(&candidate))
            {
                matched.insert(file_path);
            }
        }
    }
    if matched.is_empty() {
        let joined: Vec<String> = patterns.iter().take(5).map(|p| sanitize_name(p)).collect();
        return Err(unresolved(format!(
            "no indexed file matches: {}",
            joined.join(", ")
        )));
    }
    let seeds: BTreeSet<String> = nodes
        .iter()
        .filter(|n| matched.contains(str_of(n, "file_path")))
        .map(|n| str_of(n, "qualified_name").to_string())
        .collect();
    Ok(seeds.into_iter().collect())
}

/// `resolve_flow`: the qualified names on a flow's path, given its id or name
/// (exact, case-insensitive, then the first flow whose name contains the query).
fn resolve_flow(
    flows: &[Value],
    nodes: &[Value],
    query: &str,
) -> Result<Vec<String>, VisualizeError> {
    let id_to_qn: HashMap<i64, &str> = nodes
        .iter()
        .filter_map(|n| Some((n.get("id")?.as_i64()?, str_of(n, "qualified_name"))))
        .collect();
    let lowered = query.trim().to_lowercase();
    let name_of = |flow: &Value| py_str(Some(flow.get("name").unwrap_or(&json!(""))));
    let chosen = flows
        .iter()
        .find(|f| py_str(f.get("id")) == query || name_of(f).to_lowercase() == lowered)
        .or_else(|| {
            flows
                .iter()
                .find(|f| !lowered.is_empty() && name_of(f).to_lowercase().contains(&lowered))
        });
    let Some(chosen) = chosen else {
        return Err(unresolved(format!(
            "no execution flow matches {}; run 'codegraph build' to detect flows",
            py_repr(&sanitize_name(query))
        )));
    };
    let seeds: Vec<String> = items(chosen, "path")
        .iter()
        .filter_map(|id| id_to_qn.get(&id.as_i64()?))
        .map(|qn| qn.to_string())
        .collect();
    if seeds.is_empty() {
        return Err(unresolved(format!(
            "flow {} has no nodes present in the exported graph",
            py_repr(&sanitize_name(&py_str(chosen.get("name"))))
        )));
    }
    Ok(seeds)
}

/// The nodes a spec seeds, and the answer to its path query if it has one.
struct ResolvedSeeds {
    seeds: Vec<String>,
    seed_kind: &'static str,
    path: Vec<String>,
    path_directed: bool,
    path_error: String,
}

/// `resolve_seeds`: de-duplicated in first-seen order.
fn resolve_seeds(
    nodes: &[Value],
    edges: &[Value],
    flows: &[Value],
    spec: &NeighbourhoodSpec,
) -> Result<ResolvedSeeds, VisualizeError> {
    let mut seeds: Vec<String> = Vec::new();
    let mut seed_kind = "symbol";
    let mut path = Vec::new();
    let mut path_directed = true;
    let mut path_error = String::new();

    if let (Some(from), Some(to)) = (&spec.path_from, &spec.path_to) {
        seed_kind = "path";
        let source = resolve_symbol(nodes, from)?.remove(0);
        let target = resolve_symbol(nodes, to)?.remove(0);
        (path, path_directed) = shortest_path(edges, &source, &target);
        if path.is_empty() {
            path_error = format!(
                "no path from {} to {} through {}",
                sanitize_name(&source),
                sanitize_name(&target),
                PATH_EDGE_KINDS.join("/")
            );
            seeds.extend([source, target]);
        } else {
            seeds.extend(path.iter().cloned());
        }
    }
    if !spec.seed_symbols.is_empty() {
        if seed_kind == "path" {
            seed_kind = "mixed";
        }
        for query in &spec.seed_symbols {
            seeds.extend(resolve_symbol(nodes, query)?);
        }
    }
    if !spec.seed_files.is_empty() {
        seed_kind = if seed_kind == "symbol" {
            "file"
        } else {
            "mixed"
        };
        seeds.extend(resolve_files(nodes, &spec.seed_files)?);
    }
    if let Some(flow) = spec.seed_flow.as_deref().filter(|f| !f.is_empty()) {
        seed_kind = if seed_kind == "symbol" {
            "flow"
        } else {
            "mixed"
        };
        seeds.extend(resolve_flow(flows, nodes, flow)?);
    }

    let mut seen = HashSet::new();
    seeds.retain(|s| seen.insert(s.clone()));
    Ok(ResolvedSeeds {
        seeds,
        seed_kind,
        path,
        path_directed,
        path_error,
    })
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

/// `_parent_files`: member -> containing node, from the first `CONTAINS` edge in edge order.
fn parent_files<'a>(
    edges: &'a [Value],
    members: &HashMap<&str, usize>,
) -> HashMap<&'a str, &'a str> {
    let mut parents = HashMap::new();
    for edge in edges {
        if str_of(edge, "kind") != "CONTAINS" {
            continue;
        }
        let target = str_of(edge, "target");
        if members.contains_key(target) {
            parents.entry(target).or_insert(str_of(edge, "source"));
        }
    }
    parents
}

/// `_select_within_budget`: the payload node set, never more than `max_nodes`.
///
/// A symbol costs its slot plus, the first time, one for its containing File; when
/// only the symbol fits, the File is given up. `pinned` (a path query's answer) goes
/// first. The rest is ranked nearest hop first, then highest whole-graph degree, then
/// qualified name. Seeds are not exempt. Returns `(hop per selected node, truncated)`.
fn select_within_budget<'a>(
    hops: &HashMap<&'a str, usize>,
    degrees: &HashMap<&str, usize>,
    parents: &HashMap<&'a str, &'a str>,
    max_nodes: usize,
    pinned: &'a [String],
) -> (HashMap<&'a str, usize>, bool) {
    let mut selected: HashMap<&str, usize> = HashMap::new();
    let mut truncated = false;
    for qualified_name in pinned {
        if selected.len() >= max_nodes {
            truncated = true;
            break;
        }
        let qn = qualified_name.as_str();
        if let Some(&hop) = hops.get(qn) {
            selected.entry(qn).or_insert(hop);
        }
    }
    let mut ordered: Vec<(&str, usize)> = hops.iter().map(|(&qn, &d)| (qn, d)).collect();
    ordered.sort_by(|a, b| {
        let degree = |qn: &str| degrees.get(qn).copied().unwrap_or(0);
        a.1.cmp(&b.1)
            .then_with(|| degree(b.0).cmp(&degree(a.0)))
            .then_with(|| a.0.cmp(b.0))
    });
    for (qualified_name, distance) in ordered {
        let already = match selected.get_mut(qualified_name) {
            Some(hop) => {
                if *hop > distance {
                    *hop = distance;
                }
                true
            }
            None => false,
        };
        let mut addition: Vec<&str> = if already {
            Vec::new()
        } else {
            vec![qualified_name]
        };
        if let Some(&parent) = parents.get(qualified_name)
            && !selected.contains_key(parent)
        {
            addition.push(parent);
        }
        if addition.is_empty() {
            continue;
        }
        if selected.len() + addition.len() > max_nodes {
            if addition.len() > 1 && selected.len() < max_nodes {
                addition = vec![qualified_name];
            } else {
                truncated = true;
                continue;
            }
        }
        for member in addition {
            let hop = selected.entry(member).or_insert(distance);
            if *hop > distance {
                *hop = distance;
            }
        }
    }
    (selected, truncated)
}

/// `extract`: reduce a full payload to the neighbourhood described by `spec`.
///
/// Same shape as the full payload plus `mode: "neighbourhood"` and a `neighbourhood`
/// block (seeds, hop of every node, frontier, path, budget report). Nodes outside the
/// neighbourhood are absent. The CRG's `_export_seeded` reads only the part of the
/// store around the seeds and gives the same answer; this port always cuts the full
/// payload down.
pub(crate) fn extract(data: Value, spec: &NeighbourhoodSpec) -> Result<Value, VisualizeError> {
    let spec = spec.validate()?;
    let nodes = items(&data, "nodes");
    let edges = items(&data, "edges");
    let flows = items(&data, "flows");

    let resolved = resolve_seeds(nodes, edges, flows, &spec)?;
    let path = &resolved.path;
    if path.len() > spec.max_nodes {
        return Err(invalid(format!(
            "max-nodes {max} is below the {len} nodes on the path from {from} to {to}; \
             raise it to at least {len}",
            max = spec.max_nodes,
            len = path.len(),
            from = sanitize_name(&path[0]),
            to = sanitize_name(&path[path.len() - 1]),
        )));
    }

    let adjacency = build_adjacency(edges, None, STRUCTURAL_EDGE_KINDS, false);
    let seed_refs: Vec<&str> = resolved.seeds.iter().map(String::as_str).collect();
    let hops = hop_distances(&adjacency, &seed_refs, spec.depth);

    let mut degrees: HashMap<&str, usize> = HashMap::new();
    for edge in edges {
        *degrees.entry(str_of(edge, "source")).or_default() += 1;
        *degrees.entry(str_of(edge, "target")).or_default() += 1;
    }

    // Containing files are attached so collapse/expand and clustering still work.
    let parents = parent_files(edges, &hops);
    let (selected, truncated) =
        select_within_budget(&hops, &degrees, &parents, spec.max_nodes, path);

    // The cap can eat into the seed set itself: report it.
    let seeds_requested = resolved.seeds.len();
    let seeds: Vec<&String> = resolved
        .seeds
        .iter()
        .filter(|s| selected.contains_key(s.as_str()))
        .collect();
    let seeds_dropped = seeds_requested - seeds.len();

    // One record per qualified name (sanitising can make two collide); keep the first.
    let mut emitted: HashSet<&str> = HashSet::new();
    let out_nodes: Vec<&Value> = nodes
        .iter()
        .filter(|n| {
            let qn = str_of(n, "qualified_name");
            selected.contains_key(qn) && emitted.insert(qn)
        })
        .collect();
    let out_edges: Vec<&Value> = edges
        .iter()
        .filter(|e| {
            selected.contains_key(str_of(e, "source")) && selected.contains_key(str_of(e, "target"))
        })
        .collect();

    let kept_ids: HashSet<i64> = out_nodes
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_i64))
        .collect();
    let out_flows: Vec<&Value> = flows
        .iter()
        .filter(|f| {
            items(f, "path")
                .iter()
                .any(|id| id.as_i64().is_some_and(|id| kept_ids.contains(&id)))
        })
        .collect();
    let mut out_communities = Vec::new();
    for community in items(&data, "communities") {
        let members: Vec<&Value> = items(community, "members")
            .iter()
            .filter(|m| m.as_str().is_some_and(|m| selected.contains_key(m)))
            .collect();
        if !members.is_empty() {
            let mut trimmed = community.clone();
            trimmed["members"] = json!(members);
            out_communities.push(trimmed);
        }
    }

    let mut frontier: Vec<&str> = selected
        .iter()
        .filter(|(_, d)| **d >= spec.depth)
        .map(|(qn, _)| *qn)
        .collect();
    frontier.sort_unstable();

    let seed_query: Vec<String> = if !spec.seed_symbols.is_empty() || !spec.seed_files.is_empty() {
        spec.seed_symbols
            .iter()
            .chain(&spec.seed_files)
            .map(|q| sanitize_name(q))
            .collect()
    } else {
        spec.seed_flow
            .iter()
            .filter(|f| !f.is_empty())
            .map(|f| sanitize_name(f))
            .collect()
    };

    Ok(json!({
        "nodes": out_nodes,
        "edges": out_edges,
        "stats": data.get("stats").cloned().unwrap_or_else(|| json!({})),
        "flows": out_flows,
        "communities": out_communities,
        "mode": "neighbourhood",
        "neighbourhood": {
            "seeds": seeds,
            "seeds_requested": seeds_requested,
            "seeds_dropped": seeds_dropped,
            "seed_kind": resolved.seed_kind,
            "seed_query": seed_query,
            "depth": spec.depth,
            "render_depth": spec.effective_render_depth(),
            "hops": selected.iter().map(|(k, v)| (*k, *v)).collect::<std::collections::BTreeMap<_, _>>(),
            "frontier": frontier,
            "path": path,
            "path_directed": resolved.path_directed,
            "path_edge_kinds": PATH_EDGE_KINDS,
            "path_error": resolved.path_error,
            "structural_edge_kinds": STRUCTURAL_EDGE_KINDS,
            "truncated": truncated,
            "max_nodes": spec.max_nodes,
            "total_nodes": nodes.len(),
            "total_edges": edges.len(),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, name: &str) -> bool {
        fnmatch_regex(pattern).is_some_and(|r| r.is_match(name))
    }

    #[test]
    fn fnmatch_follows_python() {
        // Expected values from Python 3.13 `fnmatch.fnmatchcase`.
        assert!(matches("a/*.py", "a/b/c.py"));
        assert!(matches("a/**/c.py", "a/b/c.py"));
        assert!(!matches("a/**/c.py", "a/c.py"));
        assert!(matches("{a,b}.py", "{a,b}.py"));
        assert!(!matches("{a,b}.py", "a.py"));
        assert!(matches("[ab].py", "b.py"));
        assert!(!matches("[!ab].py", "b.py"));
        assert!(matches("[!ab].py", "c.py"));
        assert!(matches("[a-c].py", "b.py"));
        assert!(!matches("[c-a].py", "-.py"));
        assert!(!matches("[c-a].py", "b.py"));
        assert!(matches("[a-b-c].py", "-.py"));
        assert!(matches("[a-b-c].py", "c.py"));
        assert!(matches("[x-z-a].py", "y.py"));
        assert!(matches("[a-].py", "-.py"));
        assert!(matches("[]].py", "].py"));
        assert!(matches("[.py", "[.py"));
        assert!(matches("[&~|].py", "~.py"));
        assert!(matches("a?c", "a/c"));
        assert!(matches("[\\].py", "\\.py"));
        assert!(matches("[!].py", "[!].py"));
    }

    #[test]
    fn py_repr_quotes_like_python() {
        assert_eq!(py_repr("abc"), "'abc'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr("a\\b\n"), "'a\\\\b\\n'");
    }

    #[test]
    fn bfs_path_prefers_sorted_neighbours() {
        let edges = vec![
            json!({"kind": "CALLS", "source": "a", "target": "c"}),
            json!({"kind": "CALLS", "source": "a", "target": "b"}),
            json!({"kind": "CALLS", "source": "b", "target": "d"}),
            json!({"kind": "CALLS", "source": "c", "target": "d"}),
        ];
        assert_eq!(
            shortest_path(&edges, "a", "d"),
            (vec!["a".into(), "b".into(), "d".into()], true)
        );
        assert!(!shortest_path(&edges, "d", "a").1);
        assert_eq!(shortest_path(&edges, "a", "a"), (vec!["a".into()], true));
    }
}
