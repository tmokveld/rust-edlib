mod common;

use common::{Rng, SEED, quadratic};
use rust_edlib::{AlignmentMode, EqualityPair, ShortInfixBatch};
use std::ops::ControlFlow::{Break, Continue};

fn compare(batch: &ShortInfixBatch, queries: &[&[u8]], target: &[u8], pairs: &[EqualityPair]) {
    let scores: Vec<Vec<_>> = queries
        .iter()
        .map(|q| {
            (0..=target.len())
                .map(|end| quadratic(q, &target[..end], AlignmentMode::Suffix, pairs).distance)
                .collect()
        })
        .collect();
    let m = queries[0].len();
    for k in [0, 1, m / 2, m - 1, m, usize::MAX] {
        let mut hits = vec![Vec::new(); queries.len()];
        let flow = batch.endpoints_at_most(target, k, |index, end, score| {
            hits[index].push((end, score));
            Continue(())
        });
        assert_eq!(flow, Ok(Continue(())));
        for (index, row) in scores.iter().enumerate() {
            let expected = row.iter().copied().enumerate().filter(|&(_, s)| s <= k);
            assert!(
                hits[index].iter().copied().eq(expected),
                "index={index}, m={m}, k={k}, target={target:?}"
            );
            let mut single = Vec::new();
            let flow = batch.query_endpoints_at_most(index, target, k, |end, score| {
                single.push((end, score));
                Continue(())
            });
            assert_eq!(flow, Ok(Continue(())));
            assert_eq!(single, hits[index], "index={index}, m={m}, k={k}");
        }
    }
}

#[test]
fn rejects_empty_batches_and_unsupported_widths() {
    assert!(ShortInfixBatch::new(&[]).is_none());
    assert!(ShortInfixBatch::new(&[b""]).is_none());
    assert!(ShortInfixBatch::new(&[b"AC", b"A"]).is_none());
    assert!(ShortInfixBatch::new(&[&[0; 65]]).is_none());
}

#[test]
fn overlapping_queries_and_duplicates_match_scalar_suffixes_across_word_boundaries() {
    let mut rng = Rng::new(SEED);
    for width in [1, 31, 32, 33, 63, 64] {
        let target = rng.bytes(width + 16);
        let mut queries: Vec<_> = target.windows(width).collect();
        // Repeat an earlier lane in the partially filled final group.
        queries.push(queries[1]);
        let batch = ShortInfixBatch::new(&queries).unwrap();
        for text in [&target[..], &target[..width / 2], &[], b"\0\xff\0"] {
            compare(&batch, &queries, text, &[]);
        }
    }
}

#[test]
fn ambiguous_bytes_match_in_both_directions_without_chaining() {
    let pairs = [
        EqualityPair::new(b'A', b'N'),
        EqualityPair::new(b'N', b'C'),
        EqualityPair::new(b'N', b'A'),
        EqualityPair::new(0, 255),
        EqualityPair::new(255, 128),
    ];
    for width in [1, 32, 64] {
        let inputs = [b'A', b'N', b'C', 0, 128].map(|byte| vec![byte; width]);
        let queries = inputs.each_ref().map(Vec::as_slice);
        let batch = ShortInfixBatch::with_equalities(&queries, &pairs).unwrap();
        let text = [b"CA".as_slice(), &vec![b'N'; width], b"AC\0\xff\x80"].concat();
        compare(&batch, &queries, &text, &pairs);
        compare(&batch, &queries, &[255, 128, 0], &pairs);
    }
}

#[test]
fn all_256_literal_bytes_have_distinct_rows() {
    let bytes: Vec<_> = (0..=255).collect();
    let queries: Vec<_> = bytes.chunks_exact(1).collect();
    let batch = ShortInfixBatch::new(&queries).unwrap();
    let mut hits = Vec::new();
    let flow = batch.endpoints_at_most(&bytes, 0, |index, end, score| {
        hits.push((index, end, score));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    hits.sort_unstable();
    assert!(hits.into_iter().eq((0..256).map(|i| (i, i + 1, 0))));
}

#[test]
fn owned_batch_stops_immediately_and_restarts_after_break() {
    fn shareable<T: Send + Sync>() {}
    shareable::<ShortInfixBatch>();
    for count in [1, 19] {
        let batch = {
            let query = [b'A'; 64];
            let queries = vec![query.as_slice(); count];
            ShortInfixBatch::with_equalities(&queries, &[EqualityPair::new(b'A', b'N')]).unwrap()
        };
        let target = [b'N'; 66];
        for (k, first) in [(usize::MAX, (0, 64)), (0, (64, 0)), (1, (63, 1))] {
            let mut seen = Vec::new();
            let flow = batch.endpoints_at_most(&target, k, |_, end, score| {
                seen.push((end, score));
                Break(())
            });
            assert_eq!(flow, Ok(Break(())));
            assert_eq!(seen, [first]);
            seen.clear();
            let flow = batch.query_endpoints_at_most(count - 1, &target, k, |end, score| {
                seen.push((end, score));
                Break(())
            });
            assert_eq!(flow, Ok(Break(())));
            assert_eq!(seen, [first]);
        }
        let mut ends = vec![Vec::new(); count];
        let flow = batch.endpoints_at_most(&target, 0, |index, end, score| {
            ends[index].push((end, score));
            Continue(())
        });
        assert_eq!(flow, Ok(Continue(())));
        assert_eq!(ends, vec![vec![(64, 0), (65, 0), (66, 0)]; count]);
    }
}
