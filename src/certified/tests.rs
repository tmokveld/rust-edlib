use super::*;
use crate::{
    AlignmentMode::Global, EditOperation::*, EqualityPair, GlobalProbe, align_runs, distance,
    distance_at_most, distance_with_hint,
};

// Full scalar edit graph, independent of word boundaries and all pruning.
fn row(q: &[u8], t: &[u8], free_start: bool) -> Vec<usize> {
    let mut scores: Vec<_> = (0..=t.len())
        .map(|j| if free_start { 0 } else { j })
        .collect();
    for &a in q {
        let mut diag = scores[0];
        scores[0] += 1;
        for (j, &b) in t.iter().enumerate() {
            let prev = scores[j + 1];
            scores[j + 1] = (scores[j].min(prev) + 1).min(diag + usize::from(a != b));
            diag = prev;
        }
    }
    scores
}
pub(super) fn scalar_row(q: &[u8], t: &[u8]) -> Vec<usize> {
    row(q, t, false)
}
pub(crate) fn scalar(q: &[u8], t: &[u8]) -> usize {
    scalar_row(q, t)[t.len()]
}
pub(super) fn scalar_infix(q: &[u8], t: &[u8]) -> usize {
    *row(q, t, true).iter().min().unwrap()
}

pub(super) fn replay(q: &[u8], t: &[u8], hit: &RunAlignment, d: usize) {
    assert_eq!(hit.target, 0..t.len());
    let (mut i, mut j, mut cost, mut last) = (0, 0, 0, None);
    for &crate::Run { op, len } in &hit.runs {
        assert!(len > 0 && last.replace(op) != Some(op));
        match op {
            Match | Mismatch => {
                for k in 0..len {
                    assert_eq!(q[i + k] == t[j + k], op == Match);
                }
                i += len;
                j += len;
            }
            Delete => j += len,
            Insert => i += len,
        }
        if op != Match {
            cost += len;
        }
    }
    assert_eq!((i, j, cost, hit.score), (q.len(), t.len(), d, d));
}

#[test]
fn reused_scores_change_alphabet_orientation_width_and_cutoff() {
    let mut work = crate::kernel::Scratch::default();
    for (n, alphabet) in [
        (513, 256),
        (65, 1),
        (256, 4),
        (127, 2),
        (193, 8),
        (64, 3),
        (129, 256),
        (1, 1),
        (0, 1),
        (512, 4),
    ] {
        let q: Vec<_> = (0..n).map(|i| ((i * 197) % alphabet) as u8).collect();
        let mut t = q.clone();
        for (i, c) in t.iter_mut().enumerate() {
            if i % 3 == 0 || i + 1 == n {
                *c ^= 255;
            }
        }
        t.splice(n / 2..n / 2, [0, 255, 128]);
        for (a, b) in [(&q, &t), (&t, &q)] {
            let global = scalar(a, b);
            let prefix = *scalar_row(a, b).iter().min().unwrap();
            let ra: Vec<_> = a.iter().copied().rev().collect();
            let rb: Vec<_> = b.iter().copied().rev().collect();
            let suffix = *scalar_row(&ra, &rb).iter().min().unwrap();
            let infix = scalar_infix(a, b);
            assert_eq!(work.distance(a, b), Ok(global));
            for k in [
                0,
                3,
                infix.saturating_sub(1),
                infix,
                prefix,
                suffix,
                global.saturating_sub(1),
                global,
                usize::MAX,
            ] {
                let bounded = |d| Ok((d <= k).then_some(d));
                assert_eq!(work.global(a, b, k), bounded(global));
                assert_eq!(work.infix(a, b, k), bounded(infix));
                assert_eq!(work.anchored::<false>(a, b, k), bounded(prefix));
                assert_eq!(work.anchored::<true>(a, b, k), bounded(suffix));
            }
        }
    }
}

#[test]
fn work_and_geometry_boundaries() {
    for (n, expected) in [
        (MIN_LEN - 1, false),
        (MIN_LEN, true),
        (MIN_LEN + 1, true),
        (LONG - 1, true),
        (LONG, true),
        (LONG + 1, true),
        (MAX_LEN, true),
        (MAX_LEN + 1, false),
    ] {
        for path in [false, true] {
            assert_eq!(worthwhile(n, n, n, path), expected);
        }
    }
    assert!(!worthwhile(LONG - 1, LONG, 8192, true));
    for path in [false, true] {
        for n in [MIN_LEN, LONG, LONG + 1] {
            let k = crossover(n, n, path);
            assert!(!worthwhile(n, n + 17, k + 16, path));
            assert!(worthwhile(n, n + 17, k + 17, path));
            assert!(worthwhile(n, n + 17, k + 18, path));
        }
        assert!(worthwhile(LONG, LONG + LONG / 12, LONG, path));
        assert!(!worthwhile(LONG, LONG + LONG / 12 + 1, LONG, path));
    }
}

#[test]
fn a_longer_target_can_exceed_the_partition_limit() {
    let n = partition::MAX_LEN;
    let k = crossover(n, n, false);
    assert!(worthwhile(n, n, k, false));
    for (a, b) in [(n, n + 1), (n + 1, n)] {
        assert_eq!(crossover(a, b, false), 2 * k);
        assert!(!worthwhile(a, b, k + 1, false));
        assert!(worthwhile(a, b, 2 * k + 1, false));
    }
}

fn sample(n: usize) -> Vec<u8> {
    let mut state = 711_571_081u32;
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            b"ACGT"[(state >> 30) as usize]
        })
        .collect()
}

#[test]
fn admission_preserves_script_ties_framing_and_continuation() {
    // Every introduced byte is absent from the source, so the count is both
    // attainable and a lower bound. Break the first and last trimmed pair.
    let mut q = sample(60_000);
    for c in &mut q {
        if *c == b'T' {
            *c = b'A';
        }
    }
    let mut t = q.clone();
    let mut d = 0;
    for k in (80..q.len() - 95).step_by(7) {
        t[k] = b'T';
        d += 1;
    }
    t.insert(96, b'T');
    d += 1;
    for (a, b) in [(&q, &t), (&t, &q)] {
        let probe = GlobalProbe::new(a, b);
        assert_eq!(distance(a, b), Ok(d));
        for hint in [0, 1, d / 2, d * 2, usize::MAX] {
            assert_eq!(distance_with_hint(a, b, hint), Ok(d));
        }
        for k in [d - 1, d, d + 1] {
            let expected = (k >= d).then_some(d);
            assert_eq!(distance_at_most(a, b, k), Ok(expected));
            assert_eq!(probe.distance_at_most(k), Ok(expected));
            for run in [
                probe.align_runs(Some(k)),
                align_runs(a, b, Global, Some(k), &[]),
            ] {
                let hit = run.unwrap();
                assert_eq!(hit.as_ref().map(|a| a.score), expected);
                if let Some(hit) = hit {
                    replay(a, b, &hit, d);
                }
            }
        }
    }
    let a = &q[80..q.len() - 95];
    let b = &t[80..t.len() - 95];
    let Some(Answer::Path(hit)) = attempt(a, b, d, Some(d), true) else {
        panic!("forced compact path declined")
    };
    replay(a, b, &hit, d);
    assert!(matches!(
        attempt(a, b, d - 1, None, true),
        Some(Answer::Miss)
    ));
    // Even on an admitted core with a working certificate, a local Myers
    // call must not re-enter it and thereby bypass a failed local growth.
    let mut work = crate::kernel::Scratch::default();
    work.fail_growth = true;
    assert_eq!(work.distance(a, b), Err(crate::AlignError::InputTooLong));
    assert_eq!(work.global(a, b, d), Ok(Some(d)));

    // Force a real public dispatch to continue after its first allocation.
    corridor::FAIL_NEXT.set(true);
    replay(
        a,
        b,
        &align_runs(a, b, Global, Some(d), &[]).unwrap().unwrap(),
        d,
    );
    assert!(!corridor::FAIL_NEXT.get());
    corridor::FAIL_NEXT.set(true);
    assert_eq!(distance(a, b), Ok(d));
    assert!(!corridor::FAIL_NEXT.get());
}

#[test]
fn restart_is_exact_after_refusal_or_an_underestimate() {
    let mut q = sample(25_601);
    q.iter_mut().filter(|x| **x == b'T').for_each(|x| *x = b'A');
    let mut t = q.clone();
    let mut d = 1;
    for i in (53..q.len() - 71).step_by(9) {
        t[i] = b'T';
        d += 1;
    }
    t.insert(777, b'T');
    // Every T requires an edit. Ends are shared, the middle is short
    // enough to be ineligible standalone but eligible on a handoff.
    for (a, b) in [(&q, &t), (&t, &q)] {
        let probe = GlobalProbe::new(a, b);
        for k in [Some(d - 1), Some(d), Some(d + 1), None] {
            let expected = (k.unwrap_or(usize::MAX) >= d).then_some(d);
            for refused in [false, true] {
                corridor::FAIL_NEXT.set(refused);
                assert_eq!(probe.resume_distance(k, Some(1)), Ok(expected));
                assert!(!corridor::FAIL_NEXT.get());
                corridor::FAIL_NEXT.set(refused);
                let answer = probe.resume_runs(k, Some(1)).unwrap();
                assert!(!corridor::FAIL_NEXT.get());
                assert_eq!(answer.as_ref().map(|x| x.score), expected);
                if let Some(hit) = answer {
                    replay(a, b, &hit, d);
                }
            }
        }
    }
}

#[test]
fn restart_does_not_turn_a_prediction_into_a_cutoff() {
    let q = sample(69_771);
    let mut t = q.clone();
    let mut d = 0;
    for i in (0..q.len()).step_by(97) {
        t[i] = 255;
        d += 1;
    }
    let probe = GlobalProbe::new(&q, &t);
    assert_eq!(
        probe.resume_distance(Some(d - 1), Some(usize::MAX)),
        Ok(None)
    );
    assert_eq!(probe.resume_runs(Some(d - 1), Some(0)), Ok(None));
    replay(
        &q,
        &t,
        &probe.resume_runs(Some(d), None).unwrap().unwrap(),
        d,
    );
}

#[test]
fn restart_requires_a_single_size_tier_and_inclusive_slack() {
    let q = sample(65_536);
    for n in [16_383, 16_384, 16_385, 32_767, 32_768, 32_769, 65_535, 65_536] {
        let a = &q[..n];
        assert!(restart(a, a, 2047, false).is_none());
        match restart(a, a, 2048, true) {
            Some(Answer::Path(hit)) if n >= 16_384 => replay(a, a, &hit, 0),
            None if n < 16_384 => {}
            _ => panic!("unexpected admission or answer for length {n}"),
        }
    }
    let a = &q[..32_768];
    let mut t = a.to_vec();
    t.splice(1536..1536, [b'A'; 1024]);
    assert!(restart(a, &t, 3071, true).is_none());
    let Some(Answer::Path(hit)) = restart(a, &t, 3072, true) else {
        panic!("the length gap plus 2048 is inclusive")
    };
    replay(a, &t, &hit, 1024);
    assert!(restart(a, &q, usize::MAX, true).is_none());
}

#[test]
fn no_evidence_survives_a_failed_speculation() {
    let q = sample(MIN_LEN + 10);
    let mut t = q.clone();
    for i in [0, 1, 2, q.len() - 1] {
        t[i] = 0;
    }
    // A fifth profile symbol refuses the speculative geometry, not the call.
    assert!(attempt(&q, &t, q.len(), None, true).is_none());
    replay(
        &q,
        &t,
        &align_runs(&q, &t, Global, None, &[]).unwrap().unwrap(),
        4,
    );
    let pairs = [
        EqualityPair::new(0, b'A'),
        EqualityPair::new(0, b'C'),
        EqualityPair::new(0, b'G'),
        EqualityPair::new(0, b'T'),
    ];
    let hit = align_runs(&q, &t, Global, Some(0), &pairs)
        .unwrap()
        .unwrap();
    assert_eq!(
        (hit.score, hit.target, hit.runs),
        (
            0,
            0..t.len(),
            vec![crate::Run {
                op: Match,
                len: q.len()
            }]
        )
    );
}

#[test]
fn a_moderate_score_band_pays_for_only_the_partition() {
    let q = sample(LONG);
    let mut t = q.clone();
    let mut d = 0;
    for x in t.iter_mut().step_by(24) {
        *x = 255;
        d += 1;
    }
    // Every 255 requires an edit. No 64-byte interior can match.
    let band = crossover(LONG, LONG, false);
    assert!(band < d && d < 2 * band);
    assert!(matches!(
        attempt(&q, &t, d, Some(d), false),
        Some(Answer::Score(x)) if x == d
    ));
    assert!(matches!(
        attempt(&q, &t, d - 1, Some(d), false),
        Some(Answer::Miss)
    ));

    // With no exact interior cut, decline the speculative proof. The
    // public score then rejects by its ordinary complete solver.
    t.fill(255);
    t[..2].copy_from_slice(&q[..2]);
    t[..2].reverse();
    assert!(attempt(&q, &t, d, None, false).is_none());
    assert_eq!(distance_at_most(&q, &t, d), Ok(None));
}

#[test]
fn a_mandatory_gap_alone_does_not_justify_a_wide_score_trial() {
    let q = sample(LONG);
    let mut t = q.clone();
    t[0] = 255;
    t[LONG - 1] = 255;
    t.splice(LONG / 2..LONG / 2, [255; 2048]);
    assert_eq!(quiet_end(&q, &t, false), Some(true));
    #[cfg(edlib_counters)]
    crate::counters::reset();
    assert!(attempt(&q, &t, t.len(), None, false).is_none());
    #[cfg(edlib_counters)]
    {
        let counts = crate::counters::snapshot();
        assert_eq!(counts.partition_attempts + counts.corridor_attempts, 0);
    }
}
