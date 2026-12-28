//! macOS neither limits the memory of an account, nor says why a program was ended. So the helper
//! can't tell anybody that memory ran out, and doesn't guess. Ending a sandbox that takes too much is
//! up to the worker, which then also says so.

/// Just starts it. Only root can say what macOS ends first.
pub fn sooner<T>(start: impl FnOnce() -> T) -> T {
    start()
}

/// Nothing, because macOS has no such count.
pub struct Before;

impl Before {
    pub fn now() -> Self {
        Self
    }

    pub fn explain(self, _: i32) -> Option<&'static str> {
        None
    }
}
