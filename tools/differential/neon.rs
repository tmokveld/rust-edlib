//! Compiled into both current-source drivers, not the legacy consumer.
use super::*;
use rust_edlib::InfixQuery;
use std::ops::ControlFlow::Continue;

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

    // Partial word, wide enough for the sparse carry chain in the first
    // column to cross several register pairs. Also retain the dense control.
    for task in [AlignmentTask::Distance, AlignmentTask::Path] {
        configured_trace::<4097>(4097, 2, task);
    }
}

pub(super) fn fallback() {
    batch::check(32, 1);
    // Too few words for sparse SIMD even with a wide budget.
    let q: Vec<_> = (0..1025).map(|i| (i % 97) as u8).collect();
    let mut t = [255; 1025];
    t[512] = q[512];
    path(&q, &t, Global, &[], 1024);
    // Neither a dense nor a sparse profile warrants SIMD at k=128.
    for task in [AlignmentTask::Distance, AlignmentTask::Path] {
        configured_trace::<4097>(4097, 32, task);
    }
}
