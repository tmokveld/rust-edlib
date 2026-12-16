//! Independent of the C compiler's header checks. Freeze every v1 offset,
//! including the entire options prefix, on every supported target.
use crate::batch::ScoreResult;
use crate::ffi::{Bytes, Equality};
use crate::pair::Options;
use crate::results::{Hit, Location, Stats, Text};
use std::mem::offset_of;

macro_rules! record {
    ($ty:ty, $size:literal, $align:literal, $($field:ident: $offset:literal),+ $(,)?) => {
        const _: () = {
            assert!(size_of::<$ty>() == $size);
            assert!(align_of::<$ty>() == $align);
            $(assert!(offset_of!($ty, $field) == $offset);)+
        };
    };
}

record!(Bytes, 16, 8, data: 0, len: 8);
record!(Equality, 2, 1, first: 0, second: 1);
record!(Options, 48, 8, struct_size: 0, mode: 4, has_cutoff: 8, has_hint: 12,
    cutoff: 16, hint: 24, equalities: 32, equality_count: 40);
record!(Location, 40, 8, score: 0, query_start: 8, query_end: 16, target_start: 24, target_end: 32);
record!(ScoreResult, 16, 8, score: 0, status: 8, reserved: 12);
record!(Hit, 48, 8, location: 0, has_start: 40, has_path: 44);
record!(Text, 16, 8, data: 0, len: 8);
record!(Stats, 88, 8, matches: 0, mismatches: 8, insertions: 16, deletions: 24,
    insertion_runs: 32, deletion_runs: 40, aligned_columns: 48, gap_opens: 56,
    identity: 64, query_coverage: 72, target_coverage: 80);
