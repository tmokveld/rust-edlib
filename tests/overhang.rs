mod common;

use common::{Rng, SEED, equal};
use rust_edlib::{EqualityPair, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow::{Break, Continue};

// Full-target Wagner-Fischer DP, independent of the search windows and cutoff.
// Store scores in order: all real ends starting at one, then all virtual ends.
fn scalar(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    cost: f32,
    max: Option<usize>,
) -> Vec<usize> {
    if target.is_empty() {
        return Vec::new();
    }
    let m = query.len();
    let limit = max.unwrap_or(m).min(m - 1);
    let penalty = |r: usize| (r as f32 * cost).floor() as usize;
    let mut column: Vec<_> = (0..=m)
        .map(|i| {
            let clipped = i.min(limit);
            i - clipped + penalty(clipped)
        })
        .collect();
    let mut ends = Vec::new();
    for &byte in target {
        let mut diagonal = 0;
        for (i, &q) in query.iter().enumerate() {
            let left = column[i + 1];
            column[i + 1] = (diagonal + usize::from(!equal(q, byte, pairs)))
                .min(column[i] + 1)
                .min(left + 1);
            diagonal = left;
        }
        ends.push(column[m]);
    }
    ends.extend((1..=limit).map(|r| column[m - r] + penalty(r)));
    ends
}

fn compare(
    queries: &[&[u8]],
    target: &[u8],
    pairs: &[EqualityPair],
    cost: f32,
    max: Option<usize>,
) {
    let m = queries[0].len();
    let n = target.len();
    let batch = ShortInfixBatch::with_equalities(queries, pairs).unwrap();
    let edge = ShortOverhang::new(batch.query_len(), cost, max).unwrap();
    let expected: Vec<_> = queries
        .iter()
        .map(|q| scalar(q, target, pairs, cost, max))
        .collect();
    for k in [0, 1, 3, m / 2, m - 1, m, usize::MAX] {
        for suffix in [false, true] {
            let mut hits = vec![Vec::new(); queries.len()];
            let visit = |index: usize, end, score| {
                hits[index].push((end, score));
                Continue(())
            };
            let flow = if suffix {
                batch.overhang_suffix_at_most(target, k, &edge, visit)
            } else {
                batch.overhang_prefix_at_most(target, k, &edge, visit)
            };
            assert_eq!(flow, Ok(Continue(())));
            for (index, scores) in expected.iter().enumerate() {
                let ends: Vec<_> = scores
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &score)| {
                        let end = i + 1;
                        let wanted = if suffix {
                            end > n
                        } else {
                            end <= n.min(m.saturating_add(k))
                        };
                        (wanted && score <= k).then_some((end, score))
                    })
                    .collect();
                assert_eq!(
                    hits[index], ends,
                    "index={index}, m={m}, n={n}, cost={cost}, max={max:?}, k={k}, suffix={suffix}"
                );
            }
        }
    }
}

#[test]
fn rejects_unsupported_widths_and_costs() {
    for width in [0, 65, usize::MAX] {
        assert!(ShortOverhang::new(width, 0.5, None).is_none());
    }
    for cost in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -f32::EPSILON,
        1.0 + f32::EPSILON,
    ] {
        assert!(ShortOverhang::new(23, cost, Some(0)).is_none());
    }
}

#[test]
fn singleton_and_capped_edges_match_for_every_width() {
    let mut rng = Rng::new(SEED);
    for m in 1..=64 {
        let target = rng.bytes(2 * m + 3);
        let query = &target[2..2 + m];
        compare(&[query], &target, &[], 0.7, None);
        compare(&[query], &target[..m.div_ceil(2)], &[], 0.25, Some(7));
        compare(&[query], &target[..m], &[], 0.0, Some(0));
    }
}

#[test]
fn mixed_bytes_duplicates_and_partial_groups_match_across_word_boundaries() {
    let pairs = [
        EqualityPair::new(b'A', b'N'),
        EqualityPair::new(b'N', b'C'),
        EqualityPair::new(255, 0),
        EqualityPair::new(0, 128),
    ];
    let alphabet = [0, 255, 128, b'A', b'N', b'C', b'G', b'T'];
    let mut rng = Rng::new(SEED);
    for m in [1, 2, 23, 31, 32, 33, 63, 64] {
        let target: Vec<_> = (0..2 * m + 18)
            .map(|_| alphabet[rng.next() as usize % alphabet.len()])
            .collect();
        let mut queries: Vec<_> = target.windows(m).take(19).collect();
        queries[1] = &target[target.len() - m..];
        queries[16] = queries[1];
        for (count, cost, max) in [
            (2, 0.5, None),
            (3, 0.7, Some(usize::MAX)),
            (5, 0.0, Some(1)),
            (9, 1.0, None),
            (17, 0.0, None),
            (19, 0.25, Some(6)),
        ] {
            compare(&queries[..count], &target, &pairs, cost, max);
            compare(
                &queries[..count],
                &target[..m.div_ceil(2)],
                &pairs,
                cost,
                max,
            );
        }
    }
}

#[test]
fn short_targets_round_both_edges_independently_in_f32() {
    let queries: &[&[u8]] = &[b"ACGT", b"TCGA", b"ACGT"];
    for target in [b"".as_slice(), b"C", b"CG", b"XCG", b"ACGT"] {
        for max in [Some(0), Some(1), Some(2), None] {
            compare(queries, target, &[], 0.5, max);
        }
    }
    // In f32, 10 * 0.7 rounds to exactly 7 before flooring. Widening the cost
    // to f64 first would make this penalty 6 at either end.
    compare(&[b"A..........", b"..........A"], b"A", &[], 0.7, None);
}

#[test]
fn break_stops_all_lanes_and_does_not_consume_the_prepared_edge() {
    for m in [32, 64] {
        let query = vec![b'A'; m];
        let edge = ShortOverhang::new(m, 0.0, None).unwrap();
        for count in [1, 3, 17] {
            let batch = ShortInfixBatch::new(&vec![query.as_slice(); count]).unwrap();
            for suffix in [false, true] {
                let mut hits = Vec::new();
                let visit = |_, end, score| {
                    hits.push((end, score));
                    Break(())
                };
                let flow = if suffix {
                    batch.overhang_suffix_at_most(b"A", 0, &edge, visit)
                } else {
                    batch.overhang_prefix_at_most(b"A", 0, &edge, visit)
                };
                assert_eq!(flow, Ok(Break(())));
                assert_eq!(hits, [(if suffix { 2 } else { 1 }, 0)]);
            }
        }
    }
}
