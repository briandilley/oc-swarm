//! Every connection of a sandbox needs an open file here, and so does Docker. Systems
//! often start programs with a low limit that they may raise themselves.

use rustix::process::{Resource, getrlimit, setrlimit};

const WANTED: u64 = 65_536;
/// The most that macOS allows.
const LESS: u64 = 10_240;

/// Returns the new limit.
pub fn raise_limit() -> usize {
    let mut limit = getrlimit(Resource::Nofile);
    let start = limit.current.unwrap_or(WANTED);
    for target in [WANTED, LESS] {
        let target = target.min(limit.maximum.unwrap_or(target));
        limit.current = Some(target);
        if target > start && setrlimit(Resource::Nofile, limit).is_ok() {
            return target as usize;
        }
    }
    start.min(WANTED) as usize
}
