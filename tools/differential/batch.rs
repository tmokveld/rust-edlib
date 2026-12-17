//! Same-source comparisons only: the legacy library has no batch API.
#[path = "../batch_op.rs"]
mod batch_op;
use batch_op::BatchOp;
use rust_edlib::{EqualityPair, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow::Continue;

pub(super) fn exercise() {
    // Cross packed row boundaries and exercise partially occupied YMMs.
    for (m, count) in [(8, 17), (8, 65), (16, 17), (16, 33), (32, 17), (64, 9)] {
        check(m, count);
    }
}

pub(super) fn check(m: usize, count: usize) {
    let text: Vec<_> = (0..2 * m + count).map(|i| (i % 13) as u8).collect();
    let queries: Vec<_> = text.windows(m).take(count).collect();
    let pairs = [EqualityPair::new(0, 7), EqualityPair::new(7, 12)];
    let b = ShortInfixBatch::with_equalities(&queries, &pairs).unwrap();
    let edge = ShortOverhang::new(m, 0.25, None).unwrap();
    for t in [&text[..], &text[..m / 2], &[]] {
        for k in [0, m / 3, usize::MAX] {
            for op in [
                BatchOp::Infix,
                BatchOp::Prefix(&edge),
                BatchOp::Suffix(&edge),
            ] {
                // Different row widths may interleave lanes differently. Never
                // sort within a lane: order, duplicates and scores must agree.
                let mut hits = vec![Vec::new(); count];
                let visit = |i: usize, end, score| {
                    hits[i].push((end, score));
                    Continue(())
                };
                assert_eq!(op.run(&b, t, k, visit), Ok(Continue(())));
                let role = op.label("batch");
                println!("{role} {m} {count} {} {k} {hits:?}", t.len());
            }
        }
    }
}
