// ABOUTME: Refactoring analysis ported from code-review-graph: dead code and suggestions.
// ABOUTME: rename/apply live in plan 2; this module only reads the graph.

pub mod dead_code;
pub mod pending;
pub mod suggest;

pub use dead_code::{DeadSymbol, find_dead_code};
pub use pending::{cleanup_expired, delete_pending, load_pending, open_pending, save_pending};
pub use suggest::{Suggestion, suggest_refactorings};
