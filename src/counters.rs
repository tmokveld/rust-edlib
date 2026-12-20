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
    /// Scoring work, including samples and simultaneous scoring/trace passes.
    pub forward_columns: u64,
    /// Word updates in scoring passes.
    pub forward_words: u64,
    /// Reverse searches for infix starts, not suffix searches or traceback.
    pub reverse_searches: u64,
    /// Columns visited in reverse start recovery.
    pub reverse_columns: u64,
    /// Word updates in reverse start recovery.
    pub reverse_words: u64,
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
    /// Block payload saved by forward passes, including discarded histories.
    pub checkpoint_write_bytes: u64,
    /// Checkpoint bands written by forward passes.
    pub checkpoint_writes: u64,
    /// Block payload read during cut resolution or tile recovery.
    pub checkpoint_bytes: u64,
    /// Checkpoint bands consumed by cut resolution or tile recovery.
    pub checkpoints: u64,
    /// Split sites resolved by the sweep.
    pub certified_cuts: u64,
    /// Columns revisited during reconstruction of a known-score span.
    pub recomputed_columns: u64,
    /// Word updates in known-score recovery, including splits and tile refills.
    pub replay_words: u64,
    /// Hirschberg splits that needed fresh forward and reverse bands.
    pub splits: u64,
    /// Subset of recomputed columns used for fresh splits.
    pub split_columns: u64,
    /// Subset of replay word updates used for fresh splits.
    pub split_words: u64,
    /// Known one-edit spans recovered without Myers, including recursive children.
    pub direct_tracebacks: u64,
    /// Byte positions inspected by direct traceback, including terminating
    /// mismatches and shifted probes, excluding chunk lookahead and rescans.
    pub direct_bytes: u64,
    /// Skew probes allowing one substitution after an embedding failed.
    pub extra_attempts: u64,
    /// Definitive scores or cutoff rejections from those probes.
    pub extra_hits: u64,
    /// Unequal-length diagonal classification attempts.
    pub tail_attempts: u64,
    /// Unequal-length diagonal answers, including proven misses.
    pub tail_hits: u64,
    /// Single-displacement placement scans after a wavefront refusal.
    pub single_gap_attempts: u64,
    /// Completed single-displacement scans tightening a score bound.
    pub single_gap_bounds: u64,
    /// Narrow global wavefront trials, including retries.
    pub wave_attempts: u64,
    /// Exact scores returned from those trials.
    pub wave_hits: u64,
    /// Caller cutoffs rejected conclusively by the wavefront.
    pub wave_misses: u64,
    /// Inconclusive wavefront searches handed back to Myers.
    pub wave_restarts: u64,
    /// Total paid layers in narrow global wavefronts.
    pub wave_layers: u64,
    /// Diagonal reaches updated in narrow global wavefronts.
    pub wave_cells: u64,
    /// Largest active diagonal count in a paid layer.
    pub max_wave_width: u64,
    /// Nanoseconds in narrow wavefront trials.
    pub wave_ns: u64,
    /// Nanoseconds in narrow trials that did not settle the caller's request.
    pub declined_wave_ns: u64,
    /// Attempts to certify an entire partition.
    pub partition_attempts: u64,
    /// Certified partition answers, including proven misses.
    pub partition_hits: u64,
    /// Local partition verifications.
    pub partition_pieces: u64,
    /// Reopened cut groups.
    pub partition_reopens: u64,
    /// Hash-chain visits, including collisions.
    pub witness_visits: u64,
    /// Adaptive corridor attempts.
    pub corridor_attempts: u64,
    /// Certified corridor answers, including proven misses.
    pub corridor_hits: u64,
    /// Inconclusive corridors requiring the ordinary search.
    pub cert_fallbacks: u64,
    /// Myers words charged to unsuccessful probes.
    pub declined_words: u64,
    /// Rectangular forward work, including extensions and pilot.
    pub rectangle_words: u64,
    /// Rectangular fills including incremental updates.
    pub rectangle_fills: u64,
    /// Largest settled or provisional width in packed 128-bit lanes.
    pub max_rectangle_lanes: u64,
    /// Words in incremental extensions.
    pub extension_words: u64,
    /// Words spent establishing a connected internal path.
    pub pilot_words: u64,
    /// Suffix terms evaluated for chaining and first exits.
    pub bound_terms: u64,
    /// Passes over checkpoint intervals, including retries.
    pub refill_attempts: u64,
    /// Recomputed words in sign-only recovery.
    pub refill_words: u64,
    /// Inconclusive recovery attempts.
    pub refill_failures: u64,
    /// Long guides reflected before exclusion.
    pub reflections: u64,
    /// Nanoseconds in partition certification and any replay.
    pub partition_ns: u64,
    /// Nanoseconds constructing the corridor proposal.
    pub guide_ns: u64,
    /// Nanoseconds constructing occurrence and suffix evidence.
    pub evidence_ns: u64,
    /// Nanoseconds in the pilot.
    pub pilot_ns: u64,
    /// Nanoseconds certifying and recording settled boundaries.
    pub settle_ns: u64,
    /// Nanoseconds recovering from saved boundaries.
    pub refill_ns: u64,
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
    let mut work = WORK.get();
    work.forward_columns = work.columns - work.reverse_columns - work.recomputed_columns;
    work.forward_words = work.words - work.reverse_words - work.replay_words;
    work
}

// Measure only disjoint passes. In particular, drop a split's guard before
// descending into either child. A failed tile refill is still replay work.
pub(crate) enum Phase {
    Reverse,
    Replay,
    Split,
}

struct Measurement {
    phase: Phase,
    columns: u64,
    words: u64,
}

impl Phase {
    pub(crate) fn start(self) -> impl Drop {
        let work = WORK.get();
        Measurement {
            phase: self,
            columns: work.columns,
            words: work.words,
        }
    }
}

impl Drop for Measurement {
    fn drop(&mut self) {
        record(|work| {
            let columns = work.columns - self.columns;
            let words = work.words - self.words;
            match self.phase {
                Phase::Reverse => {
                    work.reverse_searches += 1;
                    work.reverse_columns += columns;
                    work.reverse_words += words;
                }
                Phase::Replay | Phase::Split => {
                    work.recomputed_columns += columns;
                    work.replay_words += words;
                    if matches!(self.phase, Phase::Split) {
                        work.splits += 1;
                        work.split_columns += columns;
                        work.split_words += words;
                    }
                }
            }
        });
    }
}

#[inline]
pub(crate) fn record(update: impl FnOnce(&mut Counts)) {
    let mut work = WORK.get();
    update(&mut work);
    WORK.set(work);
}
