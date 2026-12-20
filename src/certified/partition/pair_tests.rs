use super::*;
use crate::certified::tests::{scalar, scalar_row};

// Compare every admissible placement with the hull built from adjacent
// pairs. A full path can pay for arbitrary overhangs and at most k local
// edits. The same envelope must cover each cheap placement independently.
fn placements(q: &[u8], t: &[u8], k: usize) -> usize {
    let n = q.len();
    let m = t.len();
    let budget = 3 * k + n.abs_diff(m);
    let mut index = Index::for_partition(n).unwrap();
    let rows = index.adjacent(q, t, 0..n, budget).unwrap();
    assert_eq!(rows.len(), n / SEED + 1 - GROUP);
    assert!(rows.len() > 2 * k);
    let support = supported(rows, (k, 2 * k), cone(n, m, budget));
    let mut seen = 0;
    for a in 0..=m - (n - k) {
        let scores = scalar_row(q, &t[a..]);
        for (span, &cost) in scores.iter().enumerate().skip(n - k) {
            let b = a + span;
            if cost > k || a + cost + m - b > budget {
                continue;
            }
            let (lo, hi) = support.expect("a legal placement must have support");
            assert!(lo <= a as i32 && b as i32 <= n as i32 + hi);
            seen += 1;
        }
    }
    assert!(seen > 0);
    rows.iter().filter(|r| r.lo <= r.hi).count()
}

#[test]
fn both_shared_seeds_and_their_boundaries_can_carry_an_edit() {
    // Eight full seeds give five indexed pairs. Price two can destroy
    // four of those starts. Include every byte lane and both ends.
    let q: Vec<_> = (0..64).collect();
    for j in 0..=q.len() {
        let mut t = q.clone();
        t.insert(j, 255);
        assert!(placements(&q, &t, 1) >= 3);
        t[if j <= 25 { 26 } else { 25 }] = 254;
        assert!(placements(&q, &t, 2) >= 1);
        if j < q.len() {
            let mut t = q.clone();
            t.remove(j);
            assert!(placements(&q, &t, 1) >= 3);
        }
    }
    for tail in 0..SEED {
        let q: Vec<_> = (0..64 + tail).map(|i| i as u8).collect();
        let mut t = q.clone();
        t[8] = 254;
        t[24] = 255;
        assert_eq!(scalar(&q, &t), 2);
        assert_eq!(placements(&q, &t, 2), 1);
    }
}

#[test]
fn count_rows_even_if_all_witness_words_are_identical() {
    let mut index = Index::for_partition(64).unwrap();
    // Exhaust the chain quota, then reuse the same storage successfully.
    let repeated = [0; 64];
    assert!(index.adjacent(&repeated, &repeated, 0..64, 0).is_none());
    let q = [0, 0, 0, 0, 0, 0, 0, 1].repeat(8);
    let rows = index.adjacent(&q, &q, 0..64, 0).unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(supported(rows, (0, 0), (0, 0)), Some((0, 0)));
    // An exact hash collision does not count as a literal pair.
    let mut q = [0u8; 32];
    q[16..].fill(255);
    let mut t = q;
    t[..8].copy_from_slice(&1u64.rotate_left(17).to_le_bytes());
    t[8..16].copy_from_slice(&1u64.to_le_bytes());
    let rows = index.adjacent(&q, &t, 0..32, 0).unwrap();
    assert_eq!(supported(rows, (0, 0), (0, 0)), None);
}

#[test]
fn low_entropy_is_only_an_index_prediction() {
    let mut state = 0x7b3f_a5d9u32;
    let mut q: Vec<_> = (0..MIN_LEN)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 31) as u8
        })
        .collect();
    // A third symbol outside the sample cannot invalidate the proof.
    q[128] = 2;
    assert!(binary_sample(&q));
    let mut t = q.clone();
    let mut d = 0;
    for byte in t.iter_mut().step_by(37) {
        *byte = 255;
        d += 1;
    }
    // The new byte never occurs in q. Every occurrence needs an edit.
    assert!(matches!(attempt(&q,&t,d,false), Some(Answer::Score(x)) if x==d));
    assert!(matches!(attempt(&q, &t, d - 1, false), Some(Answer::Miss)));
}
