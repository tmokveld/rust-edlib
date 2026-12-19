//! Native Rust Levenshtein alignment using banded Myers bit vectors.
//!
//! Use [`distance`], [`prefix_distance`], [`suffix_distance`], or [`infix_distance`]
//! for a score alone. Their bounded variants, [`distance_at_most`],
//! [`prefix_distance_at_most`], [`suffix_distance_at_most`], and
//! [`infix_distance_at_most`], return `Ok(Some(d))` when the minimum score `d`
//! is at most the cutoff, or `Ok(None)` otherwise. An infix score-only search
//! stops at the first exact match; [`align`] collects optimal ends even for
//! [`AlignmentTask::Distance`]. For a configurable mode and extra byte
//! equalities, [`score`], [`locate`] and [`align_runs`] take the same arguments.
//! Use [`prefix_locate`], [`suffix_locate`], or
//! [`infix_locate`] to get just one score and span. Their bounded variants
//! return `Ok(None)` when the best span exceeds the cutoff.
//! [`IncrementalGlobal`] scores one growing target against fixed queries.
//! Clone an [`IncrementalGlobalState`] to explore a different continuation.
//! [`InfixQuery`] prepares one query for scoring many targets, with optional
//! byte matches supplied by [`InfixQuery::with_equalities`].
//! [`InfixQuery::endpoints_at_most`] streams every end within a fixed cutoff.
//! [`ShortInfixBatch`] streams those ends for many equal-length short queries.
//! Use [`ShortOverhang`] with a batch to discount query bytes past a target edge.
#![cfg_attr(
    not(any(feature = "avx2", feature = "avx512", feature = "neon")),
    forbid(unsafe_code)
)]
#![deny(unsafe_code)]
#![warn(missing_docs)]

// Neither the counters nor their arguments are compiled into normal builds.
#[cfg(edlib_counters)]
#[doc(hidden)]
pub mod counters;

macro_rules! count {
    ($($field:ident: $value:expr),+ $(,)?) => {
        #[cfg(edlib_counters)]
        crate::counters::record(|work| {
            $(work.$field += ($value) as u64;)+
        });
    };
}

// Record work inside a scheduled pass, not the forecasting between passes.
macro_rules! attempt {
    ($k:expr, $pass:expr) => {{
        #[cfg(edlib_counters)]
        let before = crate::counters::snapshot().words;
        let hit = $pass;
        #[cfg(edlib_counters)]
        crate::counters::pass($k, hit.is_some(), before);
        hit
    }};
}

// Phase clocks are confined to the diagnostic build, never the timing arm.
macro_rules! measure {
    ($field:ident, $expr:expr) => {{
        #[cfg(edlib_counters)]
        let start = std::time::Instant::now();
        let value = $expr;
        count!($field: start.elapsed().as_nanos());
        value
    }};
}

pub mod aligner;
mod certified;
mod kernel;
mod myers;
mod path;
mod search;
mod word;

pub use aligner::{
    AlignConfig, AlignError, Alignment, AlignmentMode, AlignmentStats, AlignmentTask, Cigar,
    CigarFormat, EditOperation, EqualityPair, GlobalProbe, IncrementalGlobal,
    IncrementalGlobalState, InfixQuery, Location, Run, RunAlignment, ShortInfixBatch,
    ShortOverhang, align, align_runs, distance, distance_at_most, distance_with_hint,
    infix_distance, infix_distance_at_most, infix_locate, infix_locate_at_most, locate,
    prefix_distance, prefix_distance_at_most, prefix_locate, prefix_locate_at_most, score,
    suffix_distance, suffix_distance_at_most, suffix_locate, suffix_locate_at_most,
};
