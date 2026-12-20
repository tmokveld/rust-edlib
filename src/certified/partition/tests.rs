use super::*;
use crate::certified::tests::{replay as check_replay, scalar, scalar_infix, scalar_row};

// Exhaust every nonnegative per-seed cost vector of sum <= s-4, not just
// binary disruption masks. Spare budget can be spent on a partial tail.
#[test]
fn last_visits_are_ordered_even_after_downward_jumps() {
    fn visit(s: usize, cost: &mut [usize; 13], j: usize) {
        if j < s {
            for total in cost[j]..=s - GROUP {
                cost[j + 1] = total;
                visit(s, cost, j + 1);
            }
            return;
        }
        let mut prev = None;
        for r in 0..=s - cost[s] - GROUP {
            let a = (0..=s).rfind(|&i| i == cost[i] + r).unwrap();
            assert!(a + GROUP <= s);
            for h in 1..=s - a {
                assert!(cost[a + h] - cost[a] < h);
            }
            if let Some(b) = prev {
                assert!(a > b);
                assert_eq!(a - b - 1, cost[a] - cost[b]);
            }
            prev = Some(a);
        }
    }
    for s in GROUP..=12 {
        visit(s, &mut [0; 13], 0);
    }
}

// Bypass the production length, density and wide gates. Use the actual
// strip index and independently enumerate ALL target ranges, not one DP end.
fn ranges(piece: &[u8], target: &[u8], i: usize, n: usize, budget: usize, k: usize) -> usize {
    let m = target.len();
    let mut q = vec![0x9c; n];
    q[i..i + piece.len()].copy_from_slice(piece);
    let mut index = Index::for_partition(piece.len()).unwrap();
    let seeds = index.witnesses(&q, target, i..i + piece.len(), budget).unwrap();
    let cone = (
        -(((budget + n - m) / 2) as i32),
        ((budget + m - n) / 2) as i32,
    );
    let support = supported(seeds, (k, k), cone);
    let mut count = 0;
    for a in 0..=m - (piece.len() - k) {
        let stop = m.min(a + piece.len() + k);
        let row = scalar_row(piece, &target[a..stop]);
        for (len, &cost) in row.iter().enumerate().skip(piece.len() - k) {
            let b = a + len;
            if cost > k || a.abs_diff(i) + cost + (m - b).abs_diff(n - i - piece.len()) > budget {
                continue;
            }
            let (lo, hi) = support.expect("legal placement lost all support");
            assert!(
                i as i32 + lo <= a as i32 && b as i32 <= (i + piece.len()) as i32 + hi,
                "{a}..{b}, k={k}, support={lo}..={hi}"
            );
            count += 1;
        }
    }
    count
}

#[test]
fn all_placements_after_indels_tails_and_crossings() {
    // Follow all match/substitute/query-only/target-only scripts through
    // two edits on six full seeds. Opposing and boundary indels are legal.
    fn scripts(q: &[u8], i: usize, t: &mut Vec<u8>, left: usize) {
        if i == q.len() {
            assert!(ranges(q, t, 0, q.len(), 6, 2) > 0);
        } else {
            t.push(q[i]);
            scripts(q, i + 1, t, left);
            t.pop();
            if left > 0 {
                t.push(q[i] ^ 255);
                scripts(q, i + 1, t, left - 1);
                t.pop();
                scripts(q, i + 1, t, left - 1);
            }
        }
        if left > 0 {
            t.push(0xff);
            scripts(q, i, t, left - 1);
            t.pop();
        }
    }
    let q: Vec<u8> = (0u8..96).map(|x| x.wrapping_mul(197)).collect();
    scripts(&q[..48], 0, &mut Vec::new(), 2);
    for tail in 0..8 {
        let a = &q[..64 + tail];
        let mut b = [&[255, 0, 128][..], a, &[17, 0]].concat();
        b.insert(3 + 16, 0);
        b.remove(3 + 49);
        for i in 0..=5 {
            assert!(ranges(a, &b, i, b.len(), 12, 4) > 0);
        }
    }
    // Two disjoint compatible chains and a crossing, partial decoy.
    let t = [&q[..], &q[32..64], &q[..32], &q[..]].concat();
    assert!(ranges(&q, &t, 80, t.len(), 160, 0) >= 2);
}

#[test]
fn support_does_not_confuse_row_extrema_with_occurrences() {
    // Middle is the only complete placement. The two isolated copies of
    // its first four seeds give the first row misleading extrema.
    let q: Vec<u8> = (0..96).collect();
    let t = [&q[..32], &[255; 40], &q, &[255; 40], &q[..32]].concat();
    assert_eq!(ranges(&q, &t, 72, t.len(), 150, 0), 1);
    let mut full = vec![254; t.len()];
    full[72..168].copy_from_slice(&q);
    let mut work = Scratch::default();
    let mut index = Index::for_partition(q.len()).unwrap();
    let rows = index.witnesses(&full, &t, 72..168, 150).unwrap();
    assert_eq!((rows[0].lo, rows[0].hi), (-72, 136));
    assert_eq!(supported(rows, (0, 0), (-75, 75)), Some((0, 0)));
    assert_eq!(cheaper(&q, &t, rows, 72, (0, 0), full.len(), &mut work), Ok(Some(true)));

    // L=1 at the last possible start, with negative diagonal and tied
    // inclusive boundaries. A missing earlier row isn't a reason to prune.
    let make = |lo, hi| Seed { next: 0, lo, hi };
    let empty = || make(i32::MAX, i32::MIN);
    let last = [empty(), empty(), make(-4, -4)];
    assert_eq!(supported(&last, (2, 2), (-4, 4)), Some((-6, -2)));
    assert_eq!(supported(&last, (2, 2), (-3, 4)), None);
    let tied = [make(-2, -2), make(0, 0), empty()];
    assert_eq!(supported(&tied, (1, 1), (-2, 0)), Some((-1, -1)));

    // An arbitrarily wide set of ties must decline, never select one copy.
    let copies = [&q[..], &[0xff; 128], &q].concat();
    let n = 4096;
    let mut global = vec![0; n];
    global[112..208].copy_from_slice(&q);
    let mut text = vec![255; n];
    text[..copies.len()].copy_from_slice(&copies);
    let seeds = index.witnesses(&global, &text, 112..208, n / 8).unwrap();
    assert_eq!(cheaper(&q, &text, seeds, 112, (0, 0), n, &mut work), Ok(None));
}

fn draw(state: &mut u32) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state as usize
}

#[test]
fn witness_windows_include_every_competitive_infix() {
    let mut state = 13;
    let mut work = Scratch::default();
    let mut index = Index::for_partition(96).unwrap();
    for n in GROUP * SEED..=96 {
        let cap = n / SEED - GROUP;
        for edits in 0..=cap + 1 {
            let q: Vec<u8> = (0..n).map(|_| draw(&mut state) as u8).collect();
            let mut t = q.clone();
            for _ in 0..edits {
                let i = draw(&mut state) % t.len();
                match draw(&mut state) % 3 {
                    0 => {
                        t.remove(i);
                    }
                    1 => t.insert(i, draw(&mut state) as u8),
                    _ => t[i] ^= 1,
                }
            }
            t.splice(..0, [0, 255, 128]);
            t.extend_from_slice(&[0, 99]);
            let d = scalar_infix(&q, &t);
            let seeds = index.witnesses(&q, &t, 0..n, 2 * n).unwrap();
            for k in 0..=cap {
                assert_eq!(
                    cheaper(&q, &t, seeds, 0, (k, k), n, &mut work),
                    Ok(Some(d <= k)),
                    "n={n}, d={d}, k={k}"
                );
            }
        }
    }
}

#[test]
fn moving_signs_replay_even_after_partial_slides_and_swaps() {
    use crate::kernel::Trace;
    let mut seed = 118131;
    let mut trace = Trace::default();
    for len in [65, 71, 72, 73, 95, 127, 128, 129, 255, 256, 259, 511, 513] {
        for gap in [0, 1, 7, 23, 55, 56] {
            let a: Vec<u8> = (0..len).map(|_| draw(&mut seed) as u8).collect();
            let mut b = a.clone();
            for _ in 0..gap {
                let at = draw(&mut seed) % (b.len() + 1);
                b.insert(at, draw(&mut seed) as u8);
            }
            for _ in 0..(56 - gap).min(21) {
                let at = draw(&mut seed) % b.len();
                b[at] ^= 255;
            }
            let d = scalar(&a, &b);
            for (q, t) in [(&a, &b), (&b, &a)] {
                let mut runs = Vec::new();
                crate::word::replay(q, t, d, &mut trace, &mut runs).unwrap();
                check_replay(
                    q,
                    t,
                    &RunAlignment {
                        runs,
                        target: 0..t.len(),
                        score: d,
                    },
                    d,
                );
            }
        }
    }
}

#[test]
fn cheaper_shifted_piece_at_the_witness_threshold() {
    // Of 32 seeds only the last four are intact. The cheaper placement
    // consumes 28 extra target bytes; its only witness is at the far end.
    let q: Vec<u8> = (0..=255).collect();
    let mut copy = Vec::new();
    for (i, word) in q.chunks_exact(SEED).enumerate() {
        copy.extend_from_slice(&word[..4]);
        if i < 28 {
            copy.push(0);
        }
        copy.extend_from_slice(&word[4..]);
    }
    let mut t = vec![255; 128];
    t.extend_from_slice(&copy);
    t.resize(512, 255);
    let mut a = [&[255; 128][..], &q, &[255; 128]].concat();
    let mut work = Scratch::default();
    let mut index = Index::for_partition(q.len()).unwrap();
    for reversed in [false, true] {
        if reversed {
            a.reverse();
            t.reverse();
        }
        let seeds = index.witnesses(&a, &t, 128..384, 128).unwrap();
        for k in [27, 28] {
            assert_eq!(
                cheaper(&a[128..384], &t, seeds, 128, (k, k), a.len(), &mut work),
                Ok(Some(k == 28))
            );
        }
    }
}

#[test]
fn literal_collisions_and_strip_edges() {
    // One bucket, many different words. A hash alone is never a witness.
    let q: Vec<_> = (0u8..32).collect();
    let mut t = q.clone();
    let collision = (1u64..)
        .map(u64::to_le_bytes)
        .find(|x| x[..] != q[..8] && bucket(x, 62) == bucket(&q, 62))
        .unwrap();
    t[..8].copy_from_slice(&collision);
    let mut index = Index::for_partition(32).unwrap();
    let seeds = index.witnesses(&q, &t, 0..32, 4).unwrap();
    assert_eq!(supported(seeds, (0, 0), (-2, 2)), None);

    // j=s-4; both directions of the global cone, including its endpoints.
    let q: Vec<u8> = (0..80).collect();
    let mut text = vec![128; 96];
    text[16..].copy_from_slice(&q);
    for j in 0..6 {
        text[16 + 8 * j + 3] ^= 1;
    }
    assert!(ranges(&q, &text, 8, 96, 22, 6) > 0);
    text.rotate_left(16);
    assert!(ranges(&q, &text, 8, 96, 22, 6) > 0);

    // A long gap can wipe out many groups; do not join the islands.
    let q: Vec<u8> = (0..=255).collect();
    let t = [&q[..80], &[0xff; 24], &q[80..]].concat();
    assert!(ranges(&q, &t, 0, q.len(), 32, 24) > 0);

    // At capacity a final seed row must still be inspected.
    let mut rows: Vec<_> = (0..(MAX_TILE + TILE) / SEED + 1 - GROUP)
        .map(|_| Seed {
            next: 0,
            lo: 0,
            hi: 0,
        })
        .collect();
    assert_eq!(supported(&rows, (0, 0), (-1, 1)), Some((0, 0)));
    rows.last_mut().unwrap().lo = 1;
    assert!(supported(&rows, (0, 0), (-1, 1)).is_none());
}

#[test]
fn interrupted_strip_then_small_colliding_tail_rebuilds_every_chain() {
    let repeated = vec![0; 4096 * SEED + GROUP * SEED];
    let mut index = Index::for_partition(repeated.len()).unwrap();
    assert!(index.witnesses(&repeated, &repeated, 0..repeated.len(), 0).is_none());

    let q: Vec<_> = (0..32).collect();
    let collision = (1u64..)
        .map(u64::to_le_bytes)
        .find(|word| word[..] != q[..8] && bucket(word, 62) == bucket(&q, 62))
        .unwrap();
    let mut t = q.clone();
    t[..8].copy_from_slice(&collision);
    for (target, hit) in [(&q, true), (&t, false), (&q, true)] {
        let rows = index.witnesses(&q, target, 0..32, 0).unwrap();
        assert_eq!(supported(rows, (0, 0), (0, 0)), hit.then_some((0, 0)));
    }
}

#[test]
fn failed_profile_growth_is_not_a_cheaper_placement_exclusion() {
    let q: Vec<_> = (0..=255).collect();
    let mut index = Index::for_partition(q.len()).unwrap();
    let rows = index.witnesses(&q, &q, 0..q.len(), 0).unwrap();
    let mut work = Scratch::default();
    assert_eq!(work.infix(&q[..65], &q, 1), Ok(Some(0)));
    work.fail_growth = true;
    assert_eq!(
        cheaper(&q, &q, rows, 0, (1, 1), q.len(), &mut work),
        Err(AlignError::InputTooLong)
    );
    assert_eq!(cheaper(&q, &q, rows, 0, (1, 1), q.len(), &mut work), Ok(Some(true)));
}

#[test]
fn reused_replay_crosses_split_and_single_word_leaves_both_ways() {
    let mut state = 7;
    let (mut q, mut t, mut cuts) = (Vec::new(), Vec::new(), Vec::new());
    let mut score = 0;
    for n in [321, 2049, 61, 128, 1793, 65, 513, 255] {
        let start = q.len();
        q.extend((0..n).map(|_| (draw(&mut state) % 255) as u8));
        t.push(255);
        t.extend_from_slice(&q[start + 1..start + n / 2]);
        t.push(255);
        t.extend_from_slice(&q[start + n / 2..start + n - 1]);
        t.push(255);
        cuts.push(((q.len(), t.len()), 3));
        score += 3; // All introduced bytes are absent from q.
    }
    let swapped = cuts.iter().map(|&((x, y), d)| ((y, x), d)).collect();
    check_replay(&q, &t, &replay(&q, &t, score, cuts).unwrap(), score);
    check_replay(&t, &q, &replay(&t, &q, score, swapped).unwrap(), score);
}

#[test]
fn packed_dna_buckets_still_require_literal_matches() {
    // The prefix selects the packed hash. A and @ have the same two
    // address bits, so even a perfect look-ahead cannot certify this hit.
    let mut s = 185;
    let q: Vec<_> = (0..(4096 + GROUP) * SEED)
        .map(|_| b"ACGT"[draw(&mut s) % 4])
        .collect();
    let mut t = q.clone();
    let i = q.iter().position(|&b| b == b'A').unwrap();
    t[i] = b'@';
    let mut index = Index::for_partition(q.len()).unwrap();
    let rows = index.witnesses(&q, &t, 0..q.len(), 0).unwrap();
    let row = &rows[i / SEED];
    assert!(row.lo > row.hi);
    assert_eq!(rows.last().unwrap().lo, 0);
}

#[test]
fn replace_left_boundary_without_leaving_a_stale_run_or_cost() {
    // One extra A after the right flank of a clean cut. Every right-hand
    // piece can start one byte later for free. The joined prefix pays it.
    let mut state = 91;
    let mut q: Vec<_> = (0..MIN_LEN).map(|_| draw(&mut state) as u8).collect();
    q[TILE..TILE + SEED].fill(b'A');
    q[TILE - 1] = b'C';
    q[TILE + SEED] = b'G';
    let mut t = q.clone();
    t.insert(TILE + SEED, b'A');
    let mut index = Index::for_partition(MIN_LEN / 4).unwrap();
    let seeds = index.witnesses(&q, &t, 0..MIN_LEN / 4, MIN_LEN / 8).unwrap();
    assert_eq!(cut(&q, &t, seeds, (0, 0), TILE), Some((TILE, TILE)));
    assert!(matches!(
        solve(&q, &t, usize::MAX, None),
        Some(Answer::Score(1))
    ));
    let mut cuts = Vec::new();
    assert!(matches!(
        solve(&q, &t, usize::MAX, Some(&mut cuts)),
        Some(Answer::Score(1))
    ));
    let ((first, _), _) = cuts[0];
    assert!(first >= 2 * TILE);
    assert_eq!(cuts.iter().map(|p| p.1).sum::<usize>(), 1);
    check_replay(&q, &t, &replay(&q, &t, 1, cuts).unwrap(), 1);
}

fn bytes_without_ff() -> Vec<u8> {
    let mut state = 91273;
    (0..MIN_LEN + MAX_TILE)
        .map(|_| (draw(&mut state) % 255) as u8)
        .collect()
}

#[test]
fn successive_reopenings_replace_only_their_own_cuts() {
    let mut q = bytes_without_ff();
    // Twice, the piece to the right of the cut can skip the extra A for
    // free. The second repair must not discard the first one's cost.
    for i in [TILE, 5 * TILE] {
        q[i - 1] = b'C';
        q[i..i + SEED].fill(b'A');
        q[i + SEED] = b'G';
    }
    let mut t = q.clone();
    for i in [5 * TILE, TILE] {
        t.insert(i + SEED, b'A');
    }
    let mut cuts = Vec::new();
    assert!(matches!(
        solve(&q, &t, usize::MAX, Some(&mut cuts)),
        Some(Answer::Score(2))
    ));
    assert!(cuts.iter().all(|&((i, _), _)| i != TILE && i != 5 * TILE));
    assert_eq!(cuts.iter().filter(|(_, d)| *d == 1).count(), 2);
    check_replay(&q, &t, &replay(&q, &t, 2, cuts).unwrap(), 2);
}

#[test]
fn duplicated_prefix_requires_repricing_several_cuts_together() {
    // The free start of any interior piece can skip a complete copy.
    // Only the prefix pays for it. Several apparent zero-cost pieces
    // must therefore disappear together, from both the score and path.
    let mut x = 0x325ac2b7;
    let q: Vec<_> = (0..MIN_LEN).map(|_| draw(&mut x) as u8).collect();
    let d = 3 * TILE + SEED * GROUP;
    let t = [&q[..d], &q].concat();
    assert!(matches!(solve(&q, &t, usize::MAX, None), Some(Answer::Score(x)) if x == d));
    let Some(Answer::Path(hit)) = attempt(&q, &t, d, true) else {
        panic!("the duplicate prefix was not recertified");
    };
    check_replay(&q, &t, &hit, d);
}

#[test]
fn mixed_indels_and_cutoffs_in_both_orientations() {
    let q = bytes_without_ff();
    let mut t = q.clone();
    let start = 3 * TILE;
    let end = start + 2 * TILE;
    t[start + 33] = 255;
    t[start + 109] = 255;
    t.remove(start + 151);
    t.insert(start + TILE + 50, 255);
    t.insert(start + TILE + 100, 255);
    // Equal flanks cancel for the oracle. Force the whole partition anyway
    // to exercise interior exclusions, Myers refill and cross-cut coalescing.
    let d = scalar(&q[start..end], &t[start..end + 1]);
    for (a, b) in [(&q, &t), (&t, &q)] {
        for path in [false, true] {
            assert!(matches!(attempt(a, b, d - 1, path), Some(Answer::Miss)));
        }
        for k in [d, d + 1] {
            assert!(matches!(attempt(a, b, k, false), Some(Answer::Score(x)) if x == d));
            let Some(Answer::Path(hit)) = attempt(a, b, k, true) else {
                panic!("expected a certified path at k={k}");
            };
            check_replay(a, b, &hit, d);
        }
    }
}

#[test]
fn unprovable_early_or_late_piece_does_not_prove_a_miss() {
    let q = bytes_without_ff();
    for at in [4 * TILE, q.len() - 2 * MAX_TILE] {
        let mut t = q.clone();
        // Every 255 costs an edit, and substitutions attain that lower bound.
        t[0] = 255;
        *t.last_mut().unwrap() = 255;
        t[at..at + MAX_TILE / 2].fill(255);
        let d = MAX_TILE / 2 + 2;
        assert!(attempt(&q, &t, d - 1, false).is_none());
        assert!(attempt(&q, &t, d, true).is_none());
    }
}

#[test]
fn interrupted_index_is_not_an_exclusion() {
    // A nonrepeat prefix with a dense strip of identical words defeats
    // the aggregate visit allowance even when the global sketch passes.
    let mut state = 7;
    let mut q: Vec<_> = (0..MIN_LEN + 4096)
        .map(|_| draw(&mut state) as u8)
        .collect();
    q[1024..3072].fill(0xff);
    let mut t = q.clone();
    for i in (0..q.len()).step_by(17) {
        t[i] ^= 1;
    }
    *t.last_mut().unwrap() ^= 1;
    assert!(!repetitive(&q));
    let mut index = Index::for_partition(q.len() / 4).unwrap();
    assert!(index.witnesses(&q, &t, 0..q.len() / 4, q.len() / 8).is_none());
    let attainable = q.len().div_ceil(17) + 1;
    assert!(attempt(&q, &t, attainable, true).is_none());
    assert!(attempt(&q, &t, 0, false).is_none());
}

#[test]
fn a_certified_prefix_can_exclude_a_limit_before_a_later_refusal() {
    let q = bytes_without_ff();
    let mut t = q.clone();
    t[0] = 255;
    t[8] = 255;
    // This late obstruction prevents certification of the whole script.
    // The first piece alone forces two edits in every competing path.
    let at = q.len() - 2 * MAX_TILE;
    t[at..at + MAX_TILE / 2].fill(255);
    assert!(matches!(attempt(&q, &t, 1, false), Some(Answer::Miss)));
    assert!(attempt(&q, &t, 2, false).is_none());
    assert!(attempt(&q, &t, 1, true).is_none());
}

#[test]
fn a_score_scan_retains_both_extreme_witness_diagonals() {
    let q: Vec<_> = (0..160).collect();
    let range = 40usize..104;
    let mut index = Index::for_partition(range.len()).unwrap();
    for shift in [-4isize, -3, 3, 4] {
        let j = range.start.checked_add_signed(shift).unwrap();
        let mut t = vec![255; q.len()];
        t[j..j + range.len()].copy_from_slice(&q[range.clone()]);
        for paired in [false, true] {
            let seeds = if paired {
                index.adjacent(&q, &t, range.clone(), 6)
            } else {
                index.witnesses(&q, &t, range.clone(), 6)
            }
            .unwrap();
            let z = shift as i32;
            assert_eq!(
                supported(seeds, (0, 0), cone(q.len(), t.len(), 6)),
                (z.abs() <= 3).then_some((z, z))
            );
        }
    }
}
