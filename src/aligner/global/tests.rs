use super::*;
use crate::certified::tests::scalar;

fn tiny_words() -> Vec<Vec<u8>> {
    let bytes = [0, 127, 255];
    (1..=5)
        .flat_map(|n| {
            (0..3usize.pow(n)).map(move |mut bits| {
                (0..n)
                    .map(|_| {
                        let b = bytes[bits % bytes.len()];
                        bits /= bytes.len();
                        b
                    })
                    .collect()
            })
        })
        .collect()
}

#[test]
fn mismatch_classes_prove_only_complete_scores_or_misses() {
    let words = tiny_words();
    for q in &words {
        for t in &words {
            if q.len() > t.len() {
                continue;
            }
            let d = scalar(q, t);
            for k in 0..=t.len() {
                if let Some(hit) = certified_diagonal::<false>(q, t, k) {
                    // A prefix proof can rule out k without proving an exact score.
                    assert_eq!(
                        hit.score.min(k + 1),
                        d.min(k + 1),
                        "q={q:?}, t={t:?}, k={k}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_unequal_tail_must_respect_every_source_tag_word() {
    let q: Vec<_> = (0..512).map(|i| i as u8).collect();
    let changed = [0u8, 63, 64, 127, 128, 191, 192, 255];
    let mut t = q.clone();
    for byte in changed {
        t[byte as usize] = 1;
    }
    t.extend([1, 2, 3]);
    let d = changed.len() + 3;
    assert_eq!(
        certified_diagonal::<false>(&q, &t, usize::MAX)
            .unwrap()
            .score,
        d
    );
    assert_eq!(scalar(&q, &t), d);
    for byte in changed {
        t[513] = byte;
        assert!(certified_diagonal::<false>(&q, &t, usize::MAX).is_none());
        let miss = certified_diagonal::<false>(&q, &t, 6).unwrap();
        assert_eq!(miss.score, 7);
        assert!(scalar(&q, &t) > 6);
    }
}

#[test]
fn the_first_two_excesses_include_substitutions_and_a_skip() {
    let words = tiny_words();
    for q in &words {
        for t in &words {
            if q.len() <= t.len() {
                let gap = t.len() - q.len();
                let d = scalar(q, t);
                // The caller first excludes a zero excess by embedding.
                let extra = (d - gap).max(1);
                assert_eq!(
                    small_excess::<false>(q, t),
                    (d <= gap + 1).then_some(1),
                    "q={q:?}, t={t:?}"
                );
                assert_eq!(
                    small_excess::<true>(q, t),
                    (d <= gap + 2).then_some(extra),
                    "q={q:?}, t={t:?}"
                );
            }
        }
    }
}

#[test]
fn an_equal_run_can_end_in_any_lane_after_a_dense_prefix() {
    for n in [31, 32, 33, 255, 256, 257, 560, 561, 562, 1080] {
        let q = vec![0; n];
        let mut t = q.clone();
        t[..16].fill(255);
        for i in 16..n {
            t[i] = 128;
            let hit = certified_diagonal::<false>(&q, &t, usize::MAX).unwrap();
            assert_eq!(hit.score, 17);
            let runs = certified_diagonal::<true>(&q, &t, usize::MAX).unwrap();
            assert_eq!(runs.score, hit.score);
            assert_eq!(runs.groups, 1 + usize::from(i != 16));
            t[i] = 0;
        }
    }
}

#[test]
fn one_through_seven_row_slides_cover_the_extreme_diagonals() {
    for n in [65, 130, 193] {
        let q: Vec<_> = (0..n).map(|i| ((i * 197) % 251) as u8).collect();
        for k in word::BAND + 1..=word::SCORE_BAND {
            for gap in 0..=k {
                let below = (k - gap) / 2;
                let above = gap + below;
                let pad = vec![255; above];
                for t in [
                    [&q[below..], &pad].concat(),
                    [&pad[..], &q[..n - below]].concat(),
                ] {
                    let d = scalar(&q, &t);
                    assert_eq!(word::sliding(&q, &t, k), (d <= k).then_some(d));
                }
            }
        }
    }
}

#[test]
fn a_completed_gap_scan_agrees_with_every_literal_split() {
    let words = tiny_words();
    for q in &words {
        for t in &words {
            if t.len() <= q.len() {
                continue;
            }
            let gap = t.len() - q.len();
            let extra = (0..=q.len())
                .map(|split| {
                    q.iter()
                        .enumerate()
                        .filter(|&(i, b)| *b != t[if i < split { i } else { i + gap }])
                        .count()
                })
                .min()
                .unwrap();
            assert!(scalar(q, t) <= gap + extra);
            for limit in 0..=q.len() {
                assert_eq!(
                    single_gap_bound(q, t, limit),
                    (extra <= limit).then_some(gap + extra)
                );
            }
        }
    }
    // Two separate insertions beat every single split.
    assert_eq!(single_gap_bound(b"ab", b"xabx", 2), Some(4));
    assert_eq!(scalar(b"ab", b"xabx"), 2);
}

#[test]
fn only_one_end_of_an_equal_length_proof_can_ignore_its_tags() {
    // First and later mismatch classes cross in both directions.
    let q = [255, 0, 128];
    let t = [128, 0, 255];
    for k in 0..=3 {
        let d = certified_diagonal::<false>(&q, &t, k).unwrap().score;
        assert_eq!(d, 2.min(k + 1));
    }
    assert!(certified_diagonal::<true>(&q, &t, usize::MAX).is_none());
    // Both endpoints cannot be ignored at once: a rotation costs two.
    assert_eq!(scalar(b"abc", b"bca"), 2);
    assert!(certified_diagonal::<false>(b"abc", b"bca", 2).is_none());
    // With a longer target, an initial insertion needs no later deletion.
    assert_eq!(scalar(b"aab", b"baaa"), 2);
    assert!(certified_diagonal::<false>(b"aab", b"baaa", 2).is_none());
}

#[test]
fn only_the_original_complete_proof_can_bypass_a_dimension_error() {
    // Exercise the 32-bit and 64-bit guard without allocating huge slices.
    let n = isize::MAX as usize / 3 + 1;
    let rejected = check_lengths(n, n);
    assert_eq!(rejected, Err(AlignError::InputTooLong));
    let mut q = [0; 256];
    let mut t = [255; 256];
    for k in [31, 32, 56, 57, 63, 64, usize::MAX] {
        let result = score_diagonal(&q, &t, k, k, rejected);
        if k >= 32 {
            assert_eq!(result, Ok(Some(256)));
        } else {
            assert_eq!(result, Err(AlignError::InputTooLong));
        }
        assert_eq!(
            score_diagonal(&q, &[255; 257], k, k, rejected),
            Err(AlignError::InputTooLong)
        );
    }
    // The new proof succeeds only after omitting the first pair.
    q[0] = 255;
    t[0] = 0;
    assert_eq!(score_diagonal(&q, &t, 32, 32, Ok(())), Ok(Some(33)));
    assert_eq!(
        score_diagonal(&q, &t, 32, 32, rejected),
        Err(AlignError::InputTooLong)
    );
    // A late conflict also defeats a complete proof despite a cheap miss.
    q[0] = 0;
    t[0] = 255;
    q[255] = 255;
    t[255] = 0;
    assert_eq!(score_diagonal(&q, &t, 63, 63, Ok(())), Ok(Some(64)));
    assert_eq!(
        score_diagonal(&q, &t, 63, 63, rejected),
        Err(AlignError::InputTooLong)
    );
}

#[test]
fn classify_every_mismatch_lane_and_group_boundary() {
    // Every nonzero target byte needs an edit. Exercise carries in both
    // directions at byte boundaries, including the high bit alone.
    let q = [0; 49];
    for n in [8, 9, 15, 16, 17, 39, 40, 41, 47, 48, 49] {
        for mask in 0..=255 {
            let mut t = [0u8; 49];
            for (i, byte) in t[..n].iter_mut().enumerate() {
                if mask & (1 << (i % 8)) != 0 {
                    *byte = [1, 127, 128, 255][(i + i / 8) % 4];
                }
            }
            let (q, t) = (&q[..n], &t[..n]);
            let d = t.iter().filter(|&&b| b != 0).count();
            let groups = t.split(|&b| b == 0).filter(|s| !s.is_empty()).count();
            let hit = certified_diagonal::<true>(q, t, usize::MAX).unwrap();
            assert_eq!((hit.score, hit.groups), (d, groups));
            for k in [0, d / 2, d.saturating_sub(1), d] {
                let hit = certified_diagonal::<false>(q, t, k).unwrap();
                assert_eq!(hit.score, d.min(k + 1));
            }
        }
    }
}

#[test]
fn tag_conflicts_cross_words_even_after_a_long_equal_run() {
    for changed in [0, 1, 63, 64, 127, 128, 191, 192, 254, 255] {
        for i in 56..80 {
            let mut q = [97u8; 80];
            let mut t = q;
            q[1] = changed;
            t[1] = changed ^ 1;
            q[i] = changed ^ 1;
            t[i] = changed;
            for (a, b) in [(&q, &t), (&t, &q)] {
                assert!(certified_diagonal::<false>(a, b, usize::MAX).is_none());
                assert!(certified_diagonal::<true>(a, b, usize::MAX).is_none());
                assert_eq!(certified_diagonal::<false>(a, b, 0).unwrap().score, 1);
            }
        }
    }
}

#[test]
fn dense_and_sparse_regions_share_tags_and_run_boundaries() {
    // The second difference can land on either side of the first
    // full word. Change density twice before the final group.
    for next in 1..=16 {
        for tail in [7, 8, 31, 32, 33, 511, 512, 513] {
            let mut q = [0; 768];
            let mut t = q;
            t[0] = 128;
            t[next..next + 17].fill(255);
            t[99..137].fill(255);
            let end = 137 + tail;
            t[end] = 128;
            let full = certified_diagonal::<true>(&q, &t, usize::MAX).unwrap();
            assert_eq!(full.score, 57);
            assert_eq!(full.groups, 3 + usize::from(next != 1));
            for k in [0, 1, 16, 17, 18, 55, 56, 57] {
                let hit = certified_diagonal::<false>(&q, &t, k).unwrap();
                assert_eq!(hit.score, (k + 1).min(57));
            }
            q[end] = 255;
            assert!(certified_diagonal::<true>(&q, &t, usize::MAX).is_none());
            assert!(certified_diagonal::<false>(&q, &t, usize::MAX).is_none());
        }
    }
}
