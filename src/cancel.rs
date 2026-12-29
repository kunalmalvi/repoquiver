//! Lets long read-only work stop once the client has cancelled the call it is
//! for. Its partial result is never sent, so it only has to end soon, and must
//! not be kept.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static SERVING: RefCell<Cancel> = RefCell::default();
}

/// Whether the call being served has been cancelled. It can be asked from any
/// thread; the default is never cancelled.
#[derive(Clone, Default)]
pub(crate) struct Cancel(Option<Arc<AtomicBool>>);

impl Cancel {
    /// That of the call this thread is serving. Other threads working for the
    /// call do not know it, so take it before handing work to them.
    pub(crate) fn current() -> Cancel {
        SERVING.with_borrow(Cancel::clone)
    }

    pub(crate) fn requested(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }
}

/// Runs `work` as the call that setting `flag` cancels.
pub(crate) fn serving<T>(flag: Arc<AtomicBool>, work: impl FnOnce() -> T) -> T {
    struct Restore(Cancel);
    impl Drop for Restore {
        fn drop(&mut self) {
            SERVING.set(std::mem::take(&mut self.0));
        }
    }
    let _restore = Restore(SERVING.replace(Cancel(Some(flag))));
    work()
}
