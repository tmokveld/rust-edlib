// Run the same public-API cases with NEON, without it, and on fallback hosts.
#[path = "common/batch.rs"]
mod batch;
mod common;

use batch::compare_batch;
use common::endpoint_scores;
use rust_edlib::{EqualityPair, InfixQuery};
use std::ops::ControlFlow::Continue;

fn compare(
    queries: &[&[u8]],
    targets: &[&[u8]],
    pairs: &[EqualityPair],
    cost: f32,
    cap: Option<usize>,
) {
    let m = queries[0].len();
    // The high bit alone becomes zero if a cutoff is truncated to a lane.
    let cutoffs = [0, 1, m / 2, m - 1, m, usize::MAX / 2 + 1, usize::MAX];
    compare_batch(queries, targets, pairs, cost, cap, &cutoffs, true);
}

#[test]
fn vector_and_group_tails_keep_lane_indices_and_duplicate_hits() {
    let counts = [1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65];
    let policies = [
        (0.0, None),
        (0.5, Some(1)),
        (0.7, Some(10)),
        (1.0, Some(usize::MAX)),
        (1.0 - f32::EPSILON, None),
        (0.25, Some(0)),
    ];
    for (case, count) in counts.into_iter().enumerate() {
        let (cost, cap) = policies[case % policies.len()];
        for m in [8, 16, 32, 64] {
            // Distinct exact ends in adjacent lanes make swapped vectors visible.
            let text: Vec<_> = (0..m + count + 3).map(|i| (i * 137) as u8).collect();
            let mut queries: Vec<_> = text.windows(m).skip(1).take(count).collect();
            if count > 2 {
                queries[count - 1] = queries[0];
            }
            compare(&queries, &[&text, &[]], &[], cost, cap);
        }
    }
}

#[test]
fn isolated_bits_alternating_and_uniform_masks_restart_after_unknown_bytes() {
    let pairs = [
        EqualityPair::new(0, 255),
        EqualityPair::new(255, 128),
        EqualityPair::new(255, 0),
    ];
    for m in [1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64] {
        let zero = vec![0; m];
        let high = vec![128; m];
        let mut first = zero.clone();
        let mut last = zero.clone();
        first[0] = 128;
        last[m - 1] = 128;
        let alternating: Vec<_> = [0, 128].into_iter().cycle().take(m).collect();
        let patterns = [&zero[..], &high, &first, &last, &alternating];
        let queries: Vec<_> = patterns.into_iter().cycle().take(17).collect();
        // 255 matches every bit; 19 matches none. Only direct equalities apply,
        // so a 128 in `first` or `last` sets just the low or high real bit.
        let text = [
            &last[..],
            &[19],
            &first,
            &[19],
            &alternating,
            &[19],
            &zero,
            &[19],
            &zero,
            &vec![255; m],
        ]
        .concat();
        compare(&queries, &[&text, &[255]], &pairs, 0.0, None);
        if m >= 31 {
            // At both edges 10 * 0.7 floors to 7 in f32, not 6 as in f64.
            compare(&queries, &[&zero[10..m - 10]], &pairs, 0.7, Some(10));
        }
    }
}

#[test]
fn full_byte_alphabet_keeps_sparse_hits_after_long_gaps() {
    let bytes: Vec<_> = (0..=255).collect();
    let text: Vec<_> = bytes.iter().copied().cycle().take(1_025).collect();
    for m in [8, 16, 32, 64] {
        let queries: Vec<_> = bytes.chunks_exact(m).cycle().take(17).collect();
        compare(&queries, &[&text], &[], 0.5, None);
    }
}

#[test]
fn unknown_bytes_keep_the_origin_and_first_column_in_word_order() {
    // The first NEON load must not exchange the two bottom scores in a pair.
    let mut prepared = InfixQuery::new(&[b'A'; 1024]).unwrap();
    let mut expected = (0..=64).map(|end| (end, 1024));
    let flow = prepared.endpoints_at_most(&[b'B'; 64], 1024, |end, score| {
        assert_eq!(expected.next(), Some((end, score)));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert_eq!(expected.next(), None);
}

#[test]
fn prepared_dense_free_starts_match_scalar_after_a_break() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    let q: Vec<_> = (0..1025).map(|i| (i % 4) as u8).collect();
    let mut t = vec![128; 291];
    t.extend(q.iter().map(|&x| if x == 0 { 255 } else { x }));
    t.extend([0, 1, 2, 3]);
    let scores = endpoint_scores(&q, &t, &pairs, 0.0, Some(0));
    let mut prepared = InfixQuery::with_equalities(&q, &pairs).unwrap();
    for k in [767, 768, 1024, usize::MAX] {
        let mut expected = scores.iter().copied().enumerate().filter(|&(_, s)| s <= k);
        let first = expected.clone().next().unwrap();
        let flow = prepared.endpoints_at_most(&t, k, |end, score| {
            assert_eq!((end, score), first);
            std::ops::ControlFlow::Break(())
        });
        assert_eq!(flow, Ok(std::ops::ControlFlow::Break(())));
        let flow = prepared.endpoints_at_most(&t, k, |end, score| {
            assert_eq!(expected.next(), Some((end, score)));
            Continue(())
        });
        assert_eq!(flow, Ok(Continue(())));
        assert_eq!(expected.next(), None);
        assert_eq!(prepared.distance_at_most(&t, k), Ok(Some(0)));
    }
}

#[test]
fn prepared_sparse_carries_and_partial_words_match_every_scalar_end() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    for m in [
        65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 511, 512, 513, 1023, 1024, 1025, 2049,
    ] {
        // The first symbol matches only bit zero. Adding its mask to the
        // initial all-one state propagates across every remaining active word.
        let mut query = vec![0; m];
        query[0] = 1;
        query[m - 1] = 128;
        let mut text = vec![255; m + 1];
        text[0] = 1;
        text[m / 2] = 3;
        text[m] = 128;
        let scores = endpoint_scores(&query, &text, &pairs, 0.0, Some(0));
        let d = *scores.iter().min().unwrap();
        let mut prepared = InfixQuery::with_equalities(&query, &pairs).unwrap();
        assert_eq!(prepared.distance(&text), Ok(d));
        for k in [0, 1, m / 2, m - 1, m, usize::MAX] {
            assert_eq!(
                prepared.distance_at_most(&text, k),
                Ok((d <= k).then_some(d))
            );
            let mut expected = scores.iter().copied().enumerate().filter(|&(_, s)| s <= k);
            let flow = prepared.endpoints_at_most(&text, k, |end, score| {
                assert_eq!(expected.next(), Some((end, score)), "m={m}, k={k}");
                Continue(())
            });
            assert_eq!(flow, Ok(Continue(())));
            assert_eq!(expected.next(), None, "m={m}, k={k}");
        }
    }
}
