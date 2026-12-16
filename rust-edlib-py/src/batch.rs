//! One dispatch point for eager, prepared and streaming batches.
use rayon::prelude::*;

#[cfg(unix)]
fn pool_is_local() -> bool {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    // Claim the process before touching Rayon, even for concurrent first calls.
    // A fork copies the registry but not the workers. Never reinitialize or wait
    // on an inherited lock; the child's serial path needs no Rayon state.
    static OWNER: AtomicU32 = AtomicU32::new(0);
    let pid = std::process::id();
    let mut owner = OWNER.load(Relaxed);
    if owner == 0 {
        owner = OWNER
            .compare_exchange(0, pid, Relaxed, Relaxed)
            .err()
            .unwrap_or(pid);
    }
    owner == pid
}

#[cfg(not(unix))]
fn pool_is_local() -> bool {
    true
}

pub(super) fn map_into<'a, T: Sync, R: Send>(
    inputs: &'a [T],
    output: &mut Vec<R>,
    compute: impl Fn(&'a T) -> R + Sync,
) {
    // Check for a fork before touching Rayon, even to ask for the pool size.
    if inputs.len() > 1 && pool_is_local() && rayon::current_num_threads() > 1 {
        inputs.par_iter().map(&compute).collect_into_vec(output);
    } else {
        output.clear();
        output.extend(inputs.iter().map(compute));
    }
}

pub(super) fn map<'a, T: Sync, R: Send>(
    inputs: &'a [T],
    compute: impl Fn(&'a T) -> R + Sync,
) -> Vec<R> {
    let mut rows = Vec::new();
    map_into(inputs, &mut rows, compute);
    rows
}
