//! What happens to commands when memory runs out, which each system decides in its own way.

#[cfg(target_os = "linux")]
#[path = "memory/linux.rs"]
mod system;

pub use system::{Before, sooner};
