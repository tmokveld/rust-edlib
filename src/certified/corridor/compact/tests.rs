use super::super::{BUDGET, grid::Edge, recover, tests::draw};
use super::*;
use crate::certified::tests::{replay, scalar, scalar_row};

// Bypass the size gates and audit every settled edge against scalar DP.
fn check(q: &[u8], t: &[u8]) {
    let d = scalar(q, t);
    for k in [0, d, d.saturating_sub(1), usize::MAX] {
        for path in [true, false] {
            let budget = Budget {
                audit: true,
                ..BUDGET
            };
            match solve(q, t, k, path, usize::MAX, budget).unwrap() {
                Answer::Miss => assert!(k < d),
                Answer::Score(v) => assert!(!path && v == d && k >= d),
                Answer::Path(hit) => {
                    assert!(path && k >= d);
                    replay(q, t, &hit, d);
                }
            }
        }
    }
}

#[test]
fn clipped_words_and_misleading_cuts() {
    for n in [1, 7, 8, 9, 63, 64, 65, 127, 128, 129, 511, 512, 513, 1025] {
        let q = draw(n);
        let mut t = q.clone();
        t[0] = if t[0] == 0 { 255 } else { 0 };
        t.splice(n / 2..n / 2, [255; 31]);
        check(&q, &t);
        check(&t, &q);
    }
    let q = draw(1201);
    let mut t = q[231..].to_vec();
    t.splice(STEP..STEP, q[..231].iter().copied());
    check(&q, &t);
    let mut t = q.clone();
    t.splice(STEP..STEP, [193; 400]);
    check(&q, &t);
    check(&q[..65], b"");
}

#[test]
fn every_cheap_placement_obeys_the_floor_and_endpoint_hulls() {
    for n in [8, 9, 17, 24, 63, 64, 65, 95] {
        let a = draw(n);
        let mut t = [&a[4..], &[255, 0, 127, 0], &a[..], &a[..n / 2]].concat();
        t[11] = 193;
        for h in [a.len().abs_diff(t.len()), t.len()] {
            let mut index = Index::new(&t, usize::MAX).unwrap();
            let mut proof = index.guide(&a).unwrap();
            proof.upper = h;
            let mut fuel = usize::MAX;
            index.build(&a, &mut proof, &mut fuel).unwrap();
            let p = &proof.pieces[0];
            for j in 0..=t.len() {
                for (len, &cost) in scalar_row(&a, &t[j..]).iter().enumerate() {
                    // The rest of this single-piece script pays for both flanks.
                    if cost + t.len() - len > h {
                        continue;
                    }
                    assert!(p.floor as usize <= cost);
                    if cost < p.skip as usize {
                        assert!((p.lo..=p.hi).contains(&(j as i32)));
                        assert!((p.lo..=p.hi).contains(&((j + len) as i32 - n as i32)));
                    }
                }
            }
        }
    }
    // A second copy on a far diagonal defeats every local seed price,
    // even though the proposal has a perfect placement at the origin.
    let a = draw(64);
    let t = [&a[..], &a[..]].concat();
    let mut index = Index::new(&t, 4096).unwrap();
    assert_eq!(index.price(&a, 0, (0, 64), 0), Some(0));
    assert_eq!(index.price(&a, 0, (0, 64), 32), Some(8));
    // Two absent overlapping words can be spoiled by the same substitution.
    assert_eq!(
        Index::new(b"AAAACAAAA", 100)
            .unwrap()
            .floor(b"AAAAAAAAA", 0, (0, 0)),
        Some(1)
    );
}

#[test]
fn collisions_are_literal_and_incomplete_chains_decline() {
    // Find two different words in one bucket, independent of the hash multiplier.
    let mut seen = vec![None; BINS];
    let (a, b) = (0..=BINS as u64)
        .find_map(|x| {
            let word = x.to_le_bytes();
            seen[bucket(&word, SHIFT)]
                .replace(word)
                .map(|old| (old, word))
        })
        .unwrap();
    assert_eq!(Index::new(&b, 1).unwrap().floor(&a, 0, (0, 0)), Some(1));
    let t = [255; 1024];
    assert_eq!(Index::new(&t, 0).unwrap().floor(&t, 0, (0, 0)), None);
    assert_eq!(Index::new(&t, 1).unwrap().price(&t, 0, (0, 0), 0), None);
    // Reaching an in-cone start is not enough if extension fuel runs out.
    let a = draw(64);
    assert_eq!(Index::new(&a, 1).unwrap().floor(&a, 0, (0, 0)), None);
}

#[test]
fn collinear_votes_and_scan_fallback() {
    let q = draw(STEP);
    let mut fuel = 16 * STEP;
    let t = [&[193; 96][..], &q].concat();
    let mut index = Index::new(&t, 1 << 20).unwrap();
    assert_eq!(index.suggest(&q, 0, &mut fuel), Some(STEP + 96));
    assert_eq!(fuel, 16 * STEP);
    let mut t = q.clone();
    t[STEP - 60..].fill(255);
    let mut index = Index::new(&t, 1 << 20).unwrap();
    assert_eq!(index.suggest(&q, 0, &mut fuel), Some(STEP));
    assert!(fuel < 16 * STEP);
    // A large jump outside even the fallback scan. Two distinct unique
    // matches agree on the new cut. A remote duplicate gets no such vote.
    let far = [&[193; 5000][..], &q].concat();
    let mut index = Index::new(&far, 1 << 20).unwrap();
    assert_eq!(index.suggest(&q, 0, &mut fuel), Some(far.len()));
    let copies = [&far[..], &q].concat();
    let mut index = Index::new(&copies, 1 << 20).unwrap();
    assert!(index.suggest(&q, 0, &mut fuel).unwrap() < far.len());
}

#[test]
fn refusal_is_not_a_miss_and_scores_need_no_history() {
    let q = draw(897);
    let mut t = q.clone();
    t.insert(10, 255);
    for b in [
        Budget { words: 0, ..BUDGET },
        Budget {
            transitions: 0,
            ..BUDGET
        },
        Budget {
            history: 0,
            ..BUDGET
        },
        Budget {
            refill: 0,
            ..BUDGET
        },
    ] {
        assert!(solve(&q, &t, 1, true, usize::MAX, b).is_none());
    }
    let b = Budget {
        history: 0,
        refill: 0,
        ..BUDGET
    };
    assert!(matches!(
        solve(&q, &t, 1, false, usize::MAX, b),
        Some(Answer::Score(1))
    ));
}

#[test]
fn sign_trace_on_binary_ties_and_forced_wide_refill() {
    let words: Vec<Vec<_>> = (1u32..128)
        .map(|n| (0..n.ilog2()).map(|i| (n >> i) as u8 & 1).collect())
        .collect();
    let sites = || {
        let mut bytes = BUDGET.history;
        vec![super::super::forward::Site::save(&Edge::default(), 0, 0, &mut bytes).unwrap()]
    };
    for t in &words {
        let profile = Profile::new(t).unwrap();
        for q in &words[1..] {
            let d = scalar(q, t);
            let hit = recover::trace(q, t, &profile, sites(), d, BUDGET).unwrap();
            replay(q, t, &hit, d);
        }
    }
    let q = draw(STEP);
    let t = [&q[..], &[255; 1350][..]].concat();
    let profile = Profile::new(&t).unwrap();
    let d = scalar(&q, &t);
    // The last six lanes alone cannot achieve the gap lower bound.
    let narrow = Budget {
        refill: 6 * 2 * STEP,
        ..BUDGET
    };
    assert!(recover::trace(&q, &t, &profile, sites(), d, narrow).is_none());
    let hit = recover::trace(&q, &t, &profile, sites(), d, BUDGET).unwrap();
    replay(&q, &t, &hit, d);
}

#[test]
fn external_script_can_be_cheaper_than_the_connected_pilot() {
    // Two local votes agree on a cut at STEP, putting the first wall at 640.
    // But any path attaining the length gap must skip the entire prefix
    // before matching q[0], so it reaches that cut at target byte 768.
    const GAP: usize = 256;
    let mut q = draw(STEP + 1);
    q.copy_within(STEP - 28..STEP, STEP - GAP - 28);
    let pad = if q[0] == 255 { 0 } else { 255 };
    let t = [&[pad; GAP][..], &q].concat();
    let budget = Budget {
        audit: true,
        ..BUDGET
    };
    let Some(Answer::Path(hit)) = solve(&q, &t, usize::MAX, true, GAP, budget) else {
        panic!("lost the tie at the external ceiling")
    };
    replay(&q, &t, &hit, GAP);
    assert!(matches!(
        solve(&q, &t, GAP - 1, false, GAP, budget),
        Some(Answer::Miss)
    ));
}

#[test]
fn inclusive_cutoffs_without_a_scalar_matrix() {
    let t = draw(32773);
    let mut q = t.clone();
    // Every 42 must be edited; diagonal substitutions attain that bound.
    for byte in q.iter_mut().step_by(12) {
        *byte = 42;
    }
    let d = q.len().div_ceil(12);
    assert!(matches!(
        solve(&q, &t, d - 1, true, usize::MAX, BUDGET),
        Some(Answer::Miss)
    ));
    for limit in [d, d + 1] {
        assert!(matches!(
            solve(&q, &t, limit, false, usize::MAX, BUDGET),
            Some(Answer::Score(v)) if v == d
        ));
    }
    let Some(Answer::Path(hit)) = solve(&q, &t, d, true, d, BUDGET) else {
        panic!("missed the inclusive cutoff")
    };
    replay(&q, &t, &hit, d);
}
