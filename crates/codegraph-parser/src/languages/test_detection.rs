// ABOUTME: Re-exports test detection from codegraph-core, where it now lives.
// ABOUTME: Keeps parser-local call sites stable while sharing logic with graph consumers.

pub use codegraph_core::test_detection::*;
