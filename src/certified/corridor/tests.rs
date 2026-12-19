use super::{grid::*, *};
use crate::certified::tests::{replay, scalar, scalar_row};

// Recompute a rectangle cold with scalar DP, independent of lane boundaries
// and extension order. Check each discarded tail, not just every 128th one.
pub(super) fn audit_block(
    a: &Search<'_>,
    k: usize,
    old: &Edge,
    edge: &Edge,
    horiz: &[H],
    cut: i32,
) {
    let start = k * STEP;
    let l = edge.first * W;
    let stop = (edge.last() * W).min(a.t.len());
    let at = |j: usize| old.value(j.min(old.last() * W)) + j.saturating_sub(old.last() * W) as i32;
    let mut row: Vec<_> = (l..=stop).map(at).collect();
    let delta = a.t.len() as i32 - a.q.len() as i32;
    let label = |i: usize, j: usize, g: i32, next: usize| {
        let z = j as i32 - i as i32;
        let mut fuel = usize::MAX;
        g + a.proof.bound(next, z, z, delta, &mut fuel).unwrap()
    };
    for j in old.first * W..l {
        assert!(label(start, j, at(j), k) >= cut);
    }
    for (x, d) in horiz.iter().enumerate() {
        let i = start + x;
        let last = *row.last().unwrap();
        if stop < a.t.len() {
            assert!(label(i, stop, last, k + 1) >= cut);
        }
        let mut diag = row[0];
        row[0] += 1;
        for y in 1..row.len() {
            let cur = (row[y] + 1)
                .min(row[y - 1] + 1)
                .min(diag + i32::from(a.q[i] != a.t[l + y - 1]));
            diag = row[y];
            row[y] = cur;
        }
        if stop == edge.last() * W {
            assert_eq!(row.last().unwrap() - last, d.value());
        }
    }
    for (r, v) in row.into_iter().enumerate() {
        assert_eq!(v, edge.value(l + r), "{k} {r}");
    }
}

pub(super) fn draw(n: usize) -> Vec<u8> {
    let mut x = 78914323u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            [0, 127, 193, 255][x as usize % 4]
        })
        .collect()
}

fn check(q: &[u8], t: &[u8], reverse: bool) {
    let d = scalar(q, t);
    if q.is_empty() {
        let hit = crate::align_runs(q, t, crate::AlignmentMode::Global, None, &[])
            .unwrap()
            .unwrap();
        replay(q, t, &hit, d);
        return;
    }
    let (mut g, _) = evidence::guide(q, t).unwrap();
    let mut fuel = usize::MAX;
    g.build(q, t, &mut fuel).unwrap();
    assert!(g.lower() <= d && d <= g.upper);
    let rev: Vec<_> = t.iter().rev().copied().collect();
    for (k, piece) in g.pieces.iter().enumerate() {
        let i = k * STEP;
        let before = scalar_row(&q[..i], t);
        let suffix = scalar_row(&q[i..].iter().rev().copied().collect::<Vec<_>>(), &rev);
        for (j, &cost) in before.iter().enumerate() {
            let z = j as i32 - i as i32;
            let mut fuel = usize::MAX;
            let h = g
                .bound(k, z, z, t.len() as i32 - q.len() as i32, &mut fuel)
                .unwrap() as usize;
            let best = suffix[t.len() - j];
            // The evidence is conditional on total cost <= U.
            if cost + best <= g.upper {
                assert!(h <= best && piece.floor as usize <= best);
            }
        }
    }
    for limit in [0, d, d.saturating_sub(1), usize::MAX] {
        for path in [false, true] {
            let (proof, _) = evidence::guide(q, t).unwrap();
            let budget = Budget {
                audit: true,
                ..BUDGET
            };
            match solve(q, t, limit, path, proof, reverse, budget)
                .expect("no refusal on tiny inputs")
            {
                Answer::Path(a) => {
                    assert!(path && limit >= d);
                    replay(q, t, &a, d);
                }
                Answer::Score(x) => {
                    assert!(!path && limit >= d);
                    assert_eq!(x, d);
                }
                Answer::Miss => assert!(limit < d),
            }
        }
    }
}

#[test]
fn binary_cutoffs_and_literal_bytes() {
    let texts: Vec<Vec<u8>> = (1u32..32)
        .map(|v| (0..v.ilog2()).map(|i| ((v >> i) & 1) as u8).collect())
        .collect();
    for q in &texts {
        for t in &texts {
            check(q, t, false);
        }
    }
    for n in [
        31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513,
    ] {
        let q = draw(n);
        let mut t = q.clone();
        t[0] = 127;
        t[n - 1] = 255;
        t.splice(n / 2..n / 2, [0, 255, 0]);
        check(&q, &t, false);
        check(&t, &q, true);
    }
    for edits in [63, 64, 65] {
        let q = vec![0; STEP];
        let mut t = q.clone();
        t[..edits].fill(255);
        assert_eq!(scalar(&q, &t), edits);
        check(&q, &t, false);
    }
}

#[test]
fn a_late_improvement_replaces_the_pilot_and_its_boundaries() {
    let q = draw(1651);
    let mut t = q[..512].to_vec();
    t.extend([255; 270]);
    t.extend_from_slice(&q[512..q.len() - 270]);
    let d = scalar(&q, &t);
    let (mut p, _) = evidence::guide(&q, &t).unwrap();
    // Force a misleading but attainable diagonal guide. The optimum needs
    // to leave the pilot near a query cut, then come back into the band.
    p.upper = q.len();
    for (k, a) in p.pieces.iter_mut().enumerate() {
        a.end = ((k + 1) * STEP).min(t.len()) as u32;
    }
    let mut fuel = usize::MAX;
    p.build(&q, &t, &mut fuel).unwrap();
    let profile = Profile::new(&t).unwrap();
    let search = Search {
        q: &q,
        t: &t,
        proof: p,
        profile: &profile,
    };
    let mut budget = Budget {
        audit: true,
        ..BUDGET
    };
    let pilot = search.pass(None, None, &mut budget).unwrap();
    assert!(pilot > d);
    let (v, sites) = search
        .certify(pilot, usize::MAX, true, &mut budget)
        .unwrap();
    assert_eq!(d, v);
    let hit = recover::trace(&q, &t, &profile, sites, v, budget).unwrap();
    replay(&q, &t, &hit, d);
}

#[test]
fn free_infix_matches_still_have_to_pay_between_hulls() {
    let q = draw(3 * STEP);
    let mut t = q.clone();
    t.splice(STEP..STEP, [255; 256]);
    let (mut p, _) = evidence::guide(&q, &t).unwrap();
    let mut fuel = usize::MAX;
    p.build(&q, &t, &mut fuel).unwrap();
    // Every piece occurs verbatim. A competitor must nevertheless leave
    // a cheap hull or move between the two separated groups of matches.
    assert!(p.pieces.iter().all(|a| a.floor == 0));
    assert!((1..=256).contains(&p.lower()));
    check(&q, &t, false);
}

#[test]
fn misplaced_guide_can_resynchronize_before_spending_the_forward_budget() {
    let q = draw(24 * STEP);
    let mut t = q.clone();
    for i in [0, t.len() - 1] {
        t[i] = if q[i] == 0 { 255 } else { 0 };
    }
    let mut proof = evidence::guide(&q, &t).unwrap().0;
    // A jump to the wrong copy carries on for many cuts before rejoining.
    // The trivial script is still attainable; the two edits at the ends
    // are necessary, and each interior piece has a cheap local placement.
    for (k, p) in proof.pieces[2..20].iter_mut().enumerate() {
        p.end = ((k + 7) * STEP).min(20 * STEP) as u32;
    }
    proof.upper = q.len();
    // Two passes over four lanes per piece plus a lane at each wall.
    let budget = Budget {
        words: 2 * 2 * 6 * q.len(),
        ..BUDGET
    };
    let Some(Answer::Path(hit)) = solve(&q, &t, usize::MAX, true, proof, false, budget) else {
        panic!()
    };
    replay(&q, &t, &hit, 2);
}

#[test]
fn duplicated_gap_with_empty_guide_spans_in_both_orientations() {
    let q = draw(9 * STEP + 37);
    let mut t = q.clone();
    let d = 5 * STEP;
    t.splice(2 * STEP..2 * STEP, q[..d].iter().copied());
    // The length difference is attainable, independent of where the
    // guide puts the jump. Reflection moves the partial tail to the front.
    for (a, b) in [(&q, &t), (&t, &q)] {
        for reverse in [false, true] {
            for k in [0, d - 1, d, usize::MAX] {
                let mut proof = evidence::guide(a, b).unwrap().0;
                proof.upper = d;
                for (i, s) in proof.pieces.iter_mut().enumerate() {
                    s.end = if i == 0 { 0 } else { b.len() as u32 };
                }
                match solve(a, b, k, true, proof, reverse, BUDGET).unwrap() {
                    Answer::Miss => assert!(k < d),
                    Answer::Path(hit) => {
                        assert!(k >= d);
                        replay(a, b, &hit, d);
                    }
                    Answer::Score(_) => unreachable!(),
                }
            }
        }
    }
}

#[test]
fn reflected_guide_may_be_the_only_optimum_outside_the_pilot() {
    // A valid first piece ends at (512,768). Reblocking after reflection
    // places the next top wall at 640. The pilot pays 257, though the
    // original 256 deletions remain attainable. Pruning ties at U loses it.
    let q = vec![0; 513];
    let t = [&[1; 256][..], &q].concat();
    let make = || {
        let (mut p, _) = evidence::guide(&q, &t).unwrap();
        p.pieces[0].end = 768;
        p.upper = 256;
        p
    };
    let mut p = make();
    p.mirror(q.len(), t.len());
    let rt: Vec<_> = t.iter().rev().copied().collect();
    let profile = Profile::new(&rt).unwrap();
    let search = Search {
        q: &q,
        t: &rt,
        proof: p,
        profile: &profile,
    };
    let mut budget = Budget {
        audit: true,
        ..BUDGET
    };
    assert_eq!(search.pass(None, None, &mut budget), Some(257));
    let Some(Answer::Path(hit)) = solve(&q, &t, 256, true, make(), true, budget) else {
        panic!()
    };
    replay(&q, &t, &hit, 256);
    assert!(matches!(
        solve(&q, &t, 255, false, make(), true, budget),
        Some(Answer::Miss)
    ));
    let q = draw(531);
    let mut t = q.clone();
    t.splice(511..511, [255; 181]);
    check(&t, &q, true);
    check(&q, &t, true);
}

#[test]
fn witness_horizon_and_interrupted_enumeration() {
    for n in [65, 129, 516] {
        let q = draw(n);
        let mut t = q[5..].to_vec();
        t.extend([0; 5]);
        let (mut p, _) = evidence::guide(&q, &t).unwrap();
        p.upper = n;
        let mut fuel = usize::MAX;
        p.build(&q, &t, &mut fuel).unwrap();
        for (k, x) in p.pieces.iter().enumerate() {
            let cut = k * STEP;
            let a = &q[cut..q.len().min(cut + STEP)];
            for j in 0..=t.len() {
                // Only lengths near a.len() can beat the skip price.
                let end = (j + a.len() + x.skip as usize).min(t.len());
                if end - j + (x.skip as usize) < a.len() {
                    continue;
                }
                for (len, &cost) in scalar_row(a, &t[j..end]).iter().enumerate() {
                    assert!(cost >= x.floor as usize);
                    if cost < x.skip as usize {
                        let z = j as i32 - cut as i32;
                        assert!((x.lo..=x.hi).contains(&z));
                        assert!((x.lo..=x.hi).contains(&(z + len as i32 - a.len() as i32)));
                    }
                }
            }
        }
    }
    let q = vec![1; 2049];
    let (mut p, _) = evidence::guide(&q, &q).unwrap();
    p.upper = q.len();
    let mut fuel = usize::MAX;
    p.build(&q, &q, &mut fuel).unwrap();
    // Even the position price must be erased when a chain is interrupted.
    assert!(p.pieces.iter().all(|a| a.skip == 0 && a.floor == 0));
}

#[test]
fn spent_resources_never_prove_a_miss_or_force_score_history() {
    let q = draw(1537);
    let mut t = q.clone();
    t.splice(513..513, [0; 94]);
    let run = |path, budget| {
        let (p, _) = evidence::guide(&q, &t).unwrap();
        solve(&q, &t, usize::MAX, path, p, false, budget)
    };
    for budget in [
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
        assert!(run(true, budget).is_none());
    }
    let (p, _) = evidence::guide(&q, &t).unwrap();
    let profile = Profile::new(&t).unwrap();
    let search = Search {
        q: &q,
        t: &t,
        proof: p,
        profile: &profile,
    };
    let mut budget = BUDGET;
    assert!(search.pass(None, None, &mut budget).is_some());
    let only_pilot = Budget {
        words: BUDGET.words - budget.words,
        ..BUDGET
    };
    for path in [false, true] {
        assert!(run(path, only_pilot).is_none());
    }
    assert!(alloc::<u128>(usize::MAX).is_none());
    let score = run(
        false,
        Budget {
            history: 0,
            refill: 0,
            ..BUDGET
        },
    );
    assert!(matches!(score, Some(Answer::Score(94))));
}

#[test]
fn settled_edges_may_be_clipped_but_never_rebased_at_zero() {
    let full = Edge {
        first: 1,
        top: 3,
        v: vec![DOWN; 9],
    };
    let mut bytes = 2 * size_of::<V>();
    let mut saved = Edge::default();
    saved.capture(&full, 6 * W, 2, &mut bytes).unwrap();
    assert_eq!(bytes, 0);
    for j in 5 * W..=7 * W {
        assert_eq!(saved.value(j), full.value(j));
    }
    assert!(saved.capture(&full, 3 * W, 3, &mut bytes).is_none());

    let q = draw(2 * STEP);
    let profile = Profile::new(&q).unwrap();
    let mut bytes = BUDGET.history;
    let bad = Edge {
        first: 4,
        top: 1,
        v: Vec::new(),
    };
    let sites = vec![
        forward::Site::save(&Edge::default(), 0, 0, &mut bytes).unwrap(),
        forward::Site::save(&bad, STEP, 0, &mut bytes).unwrap(),
    ];
    // This complete checkpoint claims a nonzero prefix cost on a zero-edit path.
    assert!(recover::trace(&q, &q, &profile, sites, 0, BUDGET).is_none());
}

#[test]
fn lost_join_replays_settled_walls_or_declines_on_exhaustion() {
    let q = draw(3 * STEP);
    let profile = Profile::new(&q).unwrap();
    let mut budget = BUDGET;
    let make = || {
        let mut bytes = BUDGET.history;
        let mut edge = Edge::default();
        let mut sites = vec![forward::Site::save(&edge, 0, 0, &mut bytes).unwrap()];
        for a in q.chunks_exact(STEP).take(2) {
            let mut next = Edge::default();
            next.from(&edge, 0, profile.words).unwrap();
            next.top += STEP as i32;
            profile.fill(a, 0, &mut next.v, &mut [RIGHT; STEP]);
            // Only the row at the far end survives: the diagonal is missing.
            sites.push(forward::Site::save(&next, q.len(), 0, &mut bytes).unwrap());
            edge = next;
        }
        sites
    };
    let hit = recover::trace(&q, &q, &profile, make(), 0, budget).unwrap();
    replay(&q, &q, &hit, 0);
    budget.words = 0;
    assert!(recover::trace(&q, &q, &profile, make(), 0, budget).is_none());
}

#[test]
fn displaced_join_replays_only_rows_that_can_reach_its_known_price() {
    for gap in [W - 1, W, W + 1] {
        let mut q: Vec<_> = draw(12 * STEP + 37).into_iter().map(|b| b & 1).collect();
        let mut t = q.clone();
        q.splice(4 * STEP + 17..4 * STEP + 17, vec![2; gap]);
        t[3 * STEP + 13] = 255;
        // The length difference and the shorter string's novel byte force
        // at least gap+1 edits. The displayed construction attains them.
        for (q, t) in [(&q, &t), (&t, &q)] {
            let profile = Profile::new(t).unwrap();
            let count = q.len().div_ceil(STEP);
            for last in [8, count - 1] {
                let mut edge = Edge::default();
                let mut sites = Vec::with_capacity(count);
                // One small strip per lost cut is affordable, but neither
                // the full settled walls nor their entire prefixes fit.
                let mut budget = Budget {
                    words: (last - 2) * 2 * STEP * (2 * STEP / W + 4),
                    history: BUDGET.history - sites.capacity() * size_of::<forward::Site>(),
                    ..BUDGET
                };
                for (k, a) in q.chunks(STEP).enumerate() {
                    let lanes = if (3..=last).contains(&k) { 0 } else { profile.words };
                    let center = if last == 8 { t.len() + W } else { 0 };
                    sites.push(forward::Site::save(&edge, center, lanes, &mut budget.history).unwrap());
                    if k + 1 < count {
                        let mut next = Edge::default();
                        let lo = usize::from(k > 0);
                        next.from(&edge, lo, profile.words).unwrap();
                        next.top += STEP as i32;
                        profile.fill(a, lo, &mut next.v, &mut [RIGHT; STEP]);
                        edge = next;
                    }
                }
                let hit = recover::trace(q, t, &profile, sites, gap + 1, budget).unwrap();
                replay(q, t, &hit, gap + 1);
            }
        }
    }
}

#[test]
fn wide_early_cut_can_recover_before_the_next_restart_without_repricing() {
    // Deliberately steer far ahead at a single cut. The guide never rules
    // out the zero-cost diagonal, but a clip near its proposed join loses it.
    let q = draw(130 * STEP);
    let proof = Proof {
        upper: q.len(),
        pieces: (1..=130)
            .map(|i| evidence::Piece {
                end: (if i < 64 { i } else { i.max(124) } * STEP) as u32,
                ..Default::default()
            })
            .collect(),
    };
    let profile = Profile::new(&q).unwrap();
    let search = Search {
        q: &q,
        t: &q,
        proof,
        profile: &profile,
    };
    let mut budget = Budget {
        history: REFILL_RESERVE + 130 * (size_of::<forward::Site>() + 8 * size_of::<V>()),
        ..BUDGET
    };
    let (cost, mut sites) = search.certify(1, 0, true, &mut budget).unwrap();
    assert_eq!(cost, 0);
    // A suffix recovered separately has reached the exact prefix endpoint.
    // Do not refund its unused checkpoints or grant another forward pass.
    sites.truncate(65);
    budget.words = 0;
    let prefix = &q[..65 * STEP];
    let hit = recover::trace(prefix, prefix, &profile, sites, cost, budget).unwrap();
    replay(prefix, prefix, &hit, 0);
}

#[test]
fn a_failed_wide_refill_must_not_starve_the_next_displaced_join() {
    let q: Vec<_> = draw(9 * STEP).into_iter().map(|b| b & 1).collect();
    let mut t = q.clone();
    t.splice(7 * STEP + 41..7 * STEP + 41, [2; W + 1]);
    let profile = Profile::new(&t).unwrap();
    let mut edge = Edge::default();
    let mut bytes = 0;
    let mut sites = vec![forward::Site::save(&edge, 0, 0, &mut bytes).unwrap()];
    for a in q.chunks_exact(STEP).take(8) {
        let mut next = Edge::default();
        next.from(&edge, 0, profile.words).unwrap();
        next.top += STEP as i32;
        profile.fill(a, 0, &mut next.v, &mut [RIGHT; STEP]);
        sites.push(forward::Site::save(&next, 0, 0, &mut bytes).unwrap());
        edge = next;
    }
    // Exactly one wall replay is affordable. Widening against the empty
    // clip uses every tile lane, but none is needed after that attempt.
    let budget = Budget {
        history: 2 * REFILL_RESERVE,
        words: 8 * STEP * profile.words * 2,
        ..BUDGET
    };
    // The novel target-only symbols give a matching lower bound.
    let hit = recover::trace(&q, &t, &profile, sites, W + 1, budget).unwrap();
    replay(&q, &t, &hit, W + 1);
}

#[test]
fn long_checkpoint_refill_and_reverse_tail_preserve_both_orientations() {
    let q = draw(65537);
    let mut t = q.clone();
    t.extend([193; 8192]);
    assert!(evidence::guide(&q, &t).unwrap().1);
    for (a, b) in [(&q, &t), (&t, &q)] {
        let (proof, reverse) = evidence::guide(a, b).unwrap();
        let Some(Answer::Path(hit)) = solve(a, b, usize::MAX, true, proof, reverse, BUDGET) else {
            panic!()
        };
        replay(a, b, &hit, 8192);
    }
    // Exercise many complete restart intervals with a localized drift.
    let q = draw(512 * 1024 + 15);
    let mut t = q.clone();
    t.insert(1023, 255);
    t.insert(1025, 127);
    let Some(Answer::Path(hit)) = attempt(&q, &t, 2, true, 2) else {
        panic!()
    };
    replay(&q, &t, &hit, 2);
}
