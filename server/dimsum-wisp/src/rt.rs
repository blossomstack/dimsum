//! Just enough async runtime for a wasi:http guest. Every WASI call the adapters make
//! blocks (`pollable.block()`, `blocking-read`), so futures here are ready once polled;
//! nothing wakes anything.

use std::future::Future;
use std::task::{Context, Poll, Waker};

/// Polls `f` until it is ready.
pub fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    // A future that stays pending is waiting on something nothing here will do.
    for _ in 0..1_000_000 {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
    panic!("future stalled: waiting on work no one runs in a wasi:http guest");
}
