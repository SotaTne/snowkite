//! Standard [`snowkite_state::StateProvider`] implementations backed by memory
//! and `std::fs`.

#![forbid(unsafe_code)]

mod fs;
mod memory;

pub use fs::FsStateProvider;
pub use memory::MemoryStateProvider;
