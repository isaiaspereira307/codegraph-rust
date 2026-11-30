// ABOUTME: Seed arguments of a neighbourhood view (port of code-review-graph's NeighbourhoodSpec).
// ABOUTME: The default spec is inactive, which means the whole graph is exported.

use super::{DEFAULT_DEPTH, DEFAULT_MAX_NODES};

/// What part of the graph a visualize export covers. With no seed it covers everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourhoodSpec {
    /// Symbol queries to seed the neighbourhood with.
    pub seed_symbols: Vec<String>,
    /// File paths whose File node and direct members become seeds.
    pub seed_files: Vec<String>,
    /// Execution flow name or id; every node on it becomes a seed.
    pub seed_flow: Option<String>,
    /// Start symbol of a shortest-path query.
    pub path_from: Option<String>,
    /// End symbol of a shortest-path query.
    pub path_to: Option<String>,
    /// Hops of context to include around the seeds.
    pub depth: usize,
    /// Hops drawn before the user expands on click (`None`: the default).
    pub render_depth: Option<usize>,
    /// Hard cap on payload nodes.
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

fn given(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|v| !v.is_empty())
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
}
