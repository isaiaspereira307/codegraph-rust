// ABOUTME: Data side of `codegraph visualize`, a port of code-review-graph's visualization.py.
// ABOUTME: Public API, shared constants, the --format exports and the error type; the page lives in the server crate.

mod aggregate;
mod formats;
mod names;
mod neighbourhood;
mod payload;

pub use aggregate::{
    RenderMode, aggregate_community, aggregate_file, has_community_data, resolve_auto_mode,
};
pub use formats::{
    export_cypher, export_graphml, export_json, export_obsidian, obsidian_slug, yaml_scalar,
};
pub use neighbourhood::{
    MAX_PATH_VISITS, NeighbourhoodSpec, PATH_EDGE_KINDS, STRUCTURAL_EDGE_KINDS, SeedReport,
    seed_report,
};
pub use payload::export_graph_data;

/// Above this many nodes `auto` mode aggregates instead of drawing the full graph.
pub const DEFAULT_MAX_FULL_NODES: usize = 3000;
/// Above this many edges `auto` mode aggregates (3x the node cap, as in the CRG).
pub const DEFAULT_MAX_FULL_EDGES: usize = 3 * DEFAULT_MAX_FULL_NODES;
/// Hops of context around the seeds of a neighbourhood view.
pub const DEFAULT_DEPTH: usize = 2;
/// Hops drawn before the user expands a neighbourhood view on click.
pub const DEFAULT_RENDER_DEPTH: usize = 1;
/// Hard cap on the nodes of a neighbourhood payload.
pub const DEFAULT_MAX_NODES: usize = 1500;

/// Why a visualize export failed. `Display` is the bare message, as the CLI prints it.
#[derive(Debug, thiserror::Error)]
pub enum VisualizeError {
    /// A seed matched no node in the graph.
    #[error("{0}")]
    SeedResolution(String),
    /// The arguments contradict each other.
    #[error("{0}")]
    InvalidArgs(String),
    /// Reading the store failed.
    #[error("{0:#}")]
    Store(#[from] anyhow::Error),
}
