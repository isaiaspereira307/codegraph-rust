// ABOUTME: Refactoring analysis ported from code-review-graph: dead code, suggestions,
// ABOUTME: rename previews, apply_refactor and pending previews. Reads the graph only.

pub mod apply;
pub mod dead_code;
pub mod difflib;
pub mod pending;
pub mod rename;
pub mod suggest;

pub use apply::{ApplyResult, DEFAULT_MAX_DIFF_FILES, MAX_DIFF_FILES_CAP, apply_refactor};
pub use dead_code::{DeadSymbol, find_dead_code};
pub use pending::{
    PendingRefactor, cleanup_expired, delete_pending, load_pending, open_pending, save_pending,
};
pub use rename::{RenameEdit, RenamePreview, rename_preview};
pub use suggest::{Suggestion, suggest_refactorings};
