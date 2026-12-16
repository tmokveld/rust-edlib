//! Compiled into both current-source drivers, not the legacy consumer.
#[path = "../batch_op.rs"]
mod batch_op;
use super::*;
use batch_op::BatchOp;
use rust_edlib::{InfixQuery, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow::Continue;

fn batch(m: usize, count: usize) {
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

fn path(q: &[u8], t: &[u8], mode: AlignmentMode, pairs: &[EqualityPair], d: usize) {
    for task in [AlignmentTask::Distance, AlignmentTask::Path] {
        let cfg = AlignConfig {
            mode,
            task,
            max_distance: Some(d),
            additional_equalities: pairs,
        };
        let result = align(q, t, &cfg).unwrap();
        let snapshot = Snapshot::capture(&result);
        // In the prefix case only the complete target contains enough matches.
        assert_snapshot(q, t, &cfg, &global_expected(t.len(), d), &snapshot);
        println!("{mode:?} {} {task:?} {d} {:?}", q.len(), snapshot.extended);
    }
}

pub(super) fn exercise() {
    for (m, count) in [(8, 65), (16, 33), (32, 17), (64, 9)] {
        batch(m, count);
    }
    let q = [0; 4096];
    let mut t = [255; 4096];
    for b in t.iter_mut().step_by(4) {
        *b = 128;
    }
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    path(&q, &t, Global, &pairs, 1024); // distance and checkpoint sweeps
    let mut prepared = InfixQuery::with_equalities(&q, &pairs).unwrap();
    assert_eq!(prepared.distance_at_most(&t, 1024), Ok(Some(1024)));
    let mut last = None;
    let flow = prepared.endpoints_at_most(&t, 1024, |end, score| {
        last = Some((end, score));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert_eq!(last, Some((t.len(), 1024)));
    t[1024..].fill(0);
    path(&q[..1408], &t[..1408], Global, &[], 1024); // recorded leaf
    path(&q, &t, Prefix, &[], 1024); // known score, forward and reverse split
}

pub(super) fn fallback() {
    batch(32, 1);
    // Sparse profiles need true carry propagation, even for a wide band.
    let q: Vec<_> = (0..4096).map(|i| (i % 97) as u8).collect();
    let mut t = q.clone();
    t[..1024].fill(255);
    path(&q, &t, Global, &[], 1024);
    // A long dense profile with a narrow budget must also stay portable.
    let q = [0; 4096];
    let mut t = q;
    t[..128].fill(255);
    path(&q, &t, Global, &[], 128);
}
