//! Per-thread diagnostics for tools/controls.sh, compiled only with `--cfg edlib_counters`.

use std::cell::{Cell, RefCell};

/// Cumulative work since `reset`, including unsuccessful passes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    /// Most recent caller-provided estimate, before clamping or trimming.
    pub hint: Option<usize>,
    /// Query profiles (including stack-based masks).
    pub profiles: u64,
    /// Myers passes, including retries, reverse searches and traceback passes, not samples.
    pub attempts: u64,
    /// Target columns updated, including projection samples.
    pub columns: u64,
    /// Active 64-bit words updated, including new band edges and partial words.
    pub words: u64,
    /// Reverse searches for infix starts, not suffix searches or traceback.
    pub reverse_searches: u64,
    /// Literal searches for an improvement after finding one edit.
    pub exact_continuations: u64,
    /// Explicit literal search windows, including Two-Way iterations but not `contains`.
    pub exact_windows: u64,
    /// Bytes offered beyond fixed-size filters, including prefix probes and
    /// the whole slice passed to `contains` even when it finds an early match.
    pub exact_verify_bytes: u64,
    /// Literal searches that exhausted the comparison budget.
    pub exact_fallbacks: u64,
    /// Candidate window comparisons, including failed probes.
    pub start_probes: u64,
    /// Bytes offered to slice comparisons or inspected individually during recovery.
    pub start_bytes: u64,
    /// Mask words offered for comparison of distinct target symbols.
    pub start_mask_words: u64,
    /// Starts copied at a verified shift.
    pub start_reuses: u64,
    /// Starts resolved by a uniform query's matching runs.
    pub start_uniform: u64,
    /// Trace payload written, including column ranges but excluding spare capacity.
    pub trace_bytes: u64,
    /// Block payload retained for the reverse checkpoint sweep.
    pub checkpoint_bytes: u64,
    /// Checkpoint bands retained for that sweep.
    pub checkpoints: u64,
    /// Split sites resolved by the sweep.
    pub certified_cuts: u64,
    /// Columns revisited during reconstruction of a known-score span.
    pub recomputed_columns: u64,
}

thread_local! {
    static WORK: Cell<Counts> = Cell::new(Counts::default());
    static PASSES: RefCell<Vec<(usize, bool, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Begin a new measurement on the calling thread.
pub fn reset() {
    WORK.set(Counts::default());
    PASSES.with_borrow_mut(Vec::clear);
}

/// Drain scheduled attempts as (inclusive bound, hit, word updates).
/// Excludes sampling, reverse location searches and recursive traceback.
pub fn take_passes() -> Vec<(usize, bool, u64)> {
    PASSES.take()
}

pub(crate) fn pass(k: usize, hit: bool, start: u64) {
    PASSES.with_borrow_mut(|p| p.push((k, hit, WORK.get().words - start)));
}

/// Read without resetting the measurement.
pub fn snapshot() -> Counts {
    WORK.get()
}

#[inline]
pub(crate) fn record(update: impl FnOnce(&mut Counts)) {
    let mut work = WORK.get();
    update(&mut work);
    WORK.set(work);
}
