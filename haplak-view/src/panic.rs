//! Catching panics in a future, with where they happened and a backtrace.
//!
//! A panic hook (installed once, chaining to the one before) records the
//! location and a backtrace when the panic happens inside [`catching`], for
//! the caller to report, and leaves it to the old hook otherwise, so each
//! panic is written to the journal once.

use crate::core::error::{Panic, payload_message};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Once;
use std::task::{Context, Poll};

thread_local! {
    /// How many `catching` polls are running on this thread.
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    /// What the hook saw, for the innermost `catching` to take.
    static CAUGHT: RefCell<Option<Panic>> = const { RefCell::new(None) };
}

static HOOK: Once = Once::new();

fn install() {
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if CATCHING.get() == 0 {
                return before(info);
            }
            let panic = Panic {
                message: payload_message(info.payload()),
                location: info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
                backtrace: std::backtrace::Backtrace::force_capture().to_string(),
            };
            CAUGHT.set(Some(panic));
        }));
    });
}

/// Runs `f`, turning a panic in it into an `Err`.  What it held is dropped
/// unfinished, so whatever it was changing may be half done: the caller
/// should drop that too.
pub async fn catching<F: Future>(f: F) -> Result<F::Output, Panic> {
    install();
    Catching { inner: Box::pin(f) }.await
}

struct Catching<F> {
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for Catching<F> {
    type Output = Result<F::Output, Panic>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        CATCHING.set(CATCHING.get() + 1);
        let polled = catch_unwind(AssertUnwindSafe(|| self.inner.as_mut().poll(cx)));
        CATCHING.set(CATCHING.get() - 1);
        match polled {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(payload) => Poll::Ready(Err(CAUGHT.take().unwrap_or_else(|| Panic { message: payload_message(payload.as_ref()), ..Panic::default() }))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panic_is_caught_with_where_it_happened() {
        assert_eq!(catching(async { 1 }).await, Ok(1));
        let p = catching(async {
            tokio::task::yield_now().await;
            panic!("boom {}", 7);
        })
        .await
        .unwrap_err();
        assert_eq!(p.message, "boom 7");
        assert!(p.location.as_deref().is_some_and(|l| l.starts_with("haplak-view/src/panic.rs:") || l.starts_with("src/panic.rs:")), "{p:?}");
        assert!(!p.backtrace.is_empty());
        // Nested: the inner one takes it.
        let outer = catching(async { catching(async { panic!("inner") }).await.unwrap_err().message }).await;
        assert_eq!(outer.as_deref(), Ok("inner"));
    }
}
