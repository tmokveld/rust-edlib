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
fn seven_and_eight_partners_match_nul_and_high_bytes_without_chaining() {
    let pairs = [0, 1, 2, 63, 64, 128, 254, 255].map(|b| EqualityPair::new(42, b));
    let queries: &[&[u8]] = &[&[42, 0], &[1, 42], &[255, 128], &[254, 42]];
    for count in [7, 8] {
        let pairs = &pairs[..count];
        let batch = ShortInfixBatch::with_equalities(queries, pairs).unwrap();
        compare(
            &batch,
            queries,
            &[0, 1, 42, 255, 254, 128, 2, 63, 64],
            pairs,
        );
    }
}

#[test]
fn last_lane_and_partial_row_preserve_duplicate_hits_and_early_stop() {
    for (width, lanes) in [(8, 64), (16, 32), (32, 16), (64, 8)] {
        let miss = vec![b'C'; width];
        let hit = vec![b'A'; width];
        let text = vec![b'N'; width + 1];
        let pairs = [EqualityPair::new(b'A', b'N')];
        let mut queries = vec![miss.as_slice(); lanes - 1];
        queries.extend([hit.as_slice(), hit.as_slice()]);
        let batch = ShortInfixBatch::with_equalities(&queries, &pairs).unwrap();

        // Only the highest bit of the first row's hit mask is set.
        // Nothing may be emitted after breaking, even in the next row.
        let mut stopped = false;
        let flow = batch.endpoints_at_most(&text, 0, |index, end, score| {
            assert!(!stopped);
            if index == lanes - 1 {
                assert_eq!((end, score), (width, 0));
                stopped = true;
                Break(())
            } else {
                Continue(())
            }
        });
        assert_eq!(flow, Ok(Break(())));
        assert!(stopped);
        compare(&batch, &queries, &text, &pairs);
    }
}

#[test]
fn an_early_hit_in_the_second_half_can_stop_the_whole_group() {
    let target = vec![b'A'; 1_000_000];
    let check = |width: usize, half: usize| {
        let miss = vec![b'B'; width];
        let hit = &target[..width];
        let mut queries = vec![miss.as_slice(); half];
        queries.push(hit);
        let batch = ShortInfixBatch::new(&queries).unwrap();

        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        let mut seen = None;
        let flow = batch.endpoints_at_most(&target, 0, |index, end, score| {
            assert_eq!(seen.replace((index, end, score)), None);
            Break(())
        });
        assert_eq!(flow, Ok(Break(())));
        assert_eq!(seen, Some((half, width, 0)));
        // No half-row may scan the entire target before checking its neighbor.
        #[cfg(edlib_counters)]
        assert!(rust_edlib::counters::snapshot().columns <= 2 * width as u64);
    };
    for (width, half) in [(1, 8), (8, 8), (16, 8), (32, 8), (33, 4), (64, 4)] {
        check(width, half);
    }
    // Nine short queries still fit in a single YMM. Put the hit in the
    // first lane of the second byte or halfword vector. Also cover the
    // first query beyond an unpacked AVX-512F row when BW is absent.
    #[cfg(all(feature = "avx2", target_arch = "x86_64", target_pointer_width = "64"))]
    if is_x86_feature_detected!("avx2") {
        for (width, half) in [(1, 32), (8, 32), (16, 16), (8, 16)] {
            check(width, half);
        }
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
