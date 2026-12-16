//! Parallel calls operate on checked Rust slices, never foreign descriptors.
use crate::{Error, OK, Result, Status};
use rayon::prelude::*;
use std::mem::MaybeUninit;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScoreResult {
    pub score: usize,
    pub status: Status,
    pub reserved: u32,
}

// A fork inherits Rayon state but not the workers. Claim the PID before
// the first use, and never touch a parent's registry in the child.
#[cfg(unix)]
fn local_pool() -> bool {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static OWNER: AtomicU32 = AtomicU32::new(0);
    let pid = std::process::id();
    match OWNER.load(Relaxed) {
        0 => {
            OWNER
                .compare_exchange(0, pid, Relaxed, Relaxed)
                .err()
                .unwrap_or(pid)
                == pid
        }
        owner => owner == pid,
    }
}

#[cfg(not(unix))]
fn local_pool() -> bool {
    true
}

pub(crate) fn fill<T: Send>(
    targets: &[&[u8]],
    slots: &mut [T],
    write: impl Fn(&[u8], &mut T) -> Result<()> + Sync,
) -> Result<()> {
    debug_assert_eq!(targets.len(), slots.len());
    // Check for a fork before touching Rayon, even to ask for the pool size.
    if targets.len() > 1 && local_pool() && rayon::current_num_threads() > 1 {
        targets
            .par_iter()
            .zip(slots)
            .try_for_each(|(t, slot)| write(t, slot))
    } else {
        targets
            .iter()
            .zip(slots)
            .try_for_each(|(t, slot)| write(t, slot))
    }
}

pub(crate) fn scores(
    targets: &[&[u8]],
    out: &mut [MaybeUninit<ScoreResult>],
    compute: impl Fn(&[u8]) -> Result<Option<usize>> + Sync,
) -> Result<()> {
    fill(targets, out, |t, slot| {
        let score = compute(t)?;
        slot.write(ScoreResult {
            score: score.unwrap_or(0),
            status: if score.is_some() {
                OK
            } else {
                Error::Miss as Status
            },
            reserved: 0,
        });
        Ok(())
    })
}
