#[path = "common/batch.rs"]
mod batch;
mod common;

use batch::compare_batch;
use common::{Rng, SEED};
use rust_edlib::{EqualityPair, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow::Break;

fn compare(
    queries: &[&[u8]],
    target: &[u8],
    pairs: &[EqualityPair],
    cost: f32,
    max: Option<usize>,
) {
    let m = queries[0].len();
    let cutoffs = [0, 1, 3, m / 2, m - 1, m, usize::MAX];
    compare_batch(queries, &[target], pairs, cost, max, &cutoffs, false);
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
fn narrow_high_lane_matches_at_both_discounted_edges() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    let (miss, hit, text) = ([0; 16], [255; 16], [128; 16]);
    for (m, lanes) in [(8, 64), (16, 32)] {
        let mut queries = vec![&miss[..m]; lanes - 1];
        queries.extend([&hit[..m], &hit[..m]]);
        // At k=0 only the top lane and its duplicate in the next group
        // match. One overhanging byte at either edge rounds down to zero.
        compare_batch(
            &queries,
            &[&text[..m]],
            &pairs,
            0.7,
            None,
            &[0, 1, m, usize::MAX],
            true,
        );
    }
}

#[test]
fn packed_rows_mask_inactive_lanes_and_restart_after_late_breaks() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    for (m, lanes) in [(8, 64), (16, 32), (32, 16), (64, 8)] {
        // Distinct windows make lane swaps visible. The last query is
        // duplicated across the row boundary, including at bit 63.
        let text: Vec<_> = (0..2 * m + lanes + 1).map(|i| (i * 137) as u8).collect();
        let mut queries: Vec<_> = text.windows(m).take(lanes).collect();
        queries.push(queries[lanes - 1]);
        let cutoffs = [0, 1, m / 2, m - 1, m, usize::MAX / 2 + 1, usize::MAX];
        for count in [lanes - 1, lanes, lanes + 1] {
            compare_batch(
                &queries[..count],
                &[&text, &text[..m / 2], &[255, 128, 0]],
                &pairs,
                0.7,
                None,
                &cutoffs,
                true,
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
