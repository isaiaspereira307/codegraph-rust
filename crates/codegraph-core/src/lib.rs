pub mod artifact_cache;
pub mod config_manager;
pub mod error;
pub mod incremental;
pub mod mmap;
pub mod node;
pub mod shared;
pub mod test_detection;
pub mod traits;
pub mod types;
pub mod watch;

pub use config_manager::*;
pub use error::*;
pub use incremental::*;
pub use mmap::*;
pub use node::*;
pub use shared::*;
pub use traits::*;
pub use types::*;
pub use watch::*;

// Use jemalloc as the global allocator when the feature is enabled
#[cfg(feature = "jemalloc")]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
