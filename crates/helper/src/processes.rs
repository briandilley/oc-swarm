//! What runs on this computer, and what of it belongs together. Each system has its own way to say
//! that, in a file of its own with the same functions.

#[cfg(target_os = "linux")]
#[path = "processes/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "processes/macos.rs"]
mod system;

pub use system::{Family, all, arguments, file, is_ours, is_system, name, own_file, parent};

use rustix::process::{Signal, kill_process};

impl Family {
    /// Signals all of it.
    pub fn signal(&mut self, signal: Signal) {
        for process in self.running() {
            let _ = kill_process(process, signal);
        }
    }
}
