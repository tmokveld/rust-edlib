use super::*;
use crate::certified::tests::scalar;

#[test]
fn every_binary_cone_brackets_the_scalar_optimum() {
    let strings: Vec<Vec<_>> = (1..=6)
        .flat_map(|n| (0..1usize << n).map(move |x| (0..n).map(|i| ((x >> i) & 1) as u8).collect()))
        .collect();
    for q in &strings {
        for t in &strings {
            if t.len() < q.len() || q[0] == t[0] {
                continue;
            }
            let gap = t.len() - q.len();
            let d = scalar(q, t);
            for k in gap..=t.len() {
                // Only the active cone and the two guards are available.
                let mut f = vec![0; k - gap + 3];
                let b = fill::<false>(q, t, k, &mut f);
                assert_eq!(b.lower, d.min(k + 1));
                assert!(b.upper >= d);
                if d <= k {
                    assert_eq!(b.upper, d);
                }
            }
        }
    }
}

#[test]
fn packed_extensions_cover_partial_words_and_virtual_reaches() {
    for len in [1, 7, 8, 9, 31, 32, 33, 65, 513] {
        let q = vec![255; len];
        let mut t = q.clone();
        for i in 0..=len {
            if i < len {
                t[i] = 0;
            }
            for start in 0..=i {
                assert_eq!(extend::<true>(&q, &t, start, start), i - start);
                assert_eq!(extend::<false>(&q, &t, start, start), i - start);
            }
            if i < len {
                t[i] = 255;
            }
        }
        assert_eq!(extend::<true>(&q, &t, len + 1, 0), 0);
        assert_eq!(extend::<true>(&q, &t, 0, len + 1), 0);
    }
}

#[test]
fn a_long_displacement_needs_only_the_excess_budget() {
    let q: Vec<_> = (0..1025).map(|i| (i % 17) as u8).collect();
    for extra in [0, 1, 8, 16, 191, 192, 193, 194] {
        let gap = 512;
        let mut t = q.clone();
        t[..extra].fill(255);
        t.extend(std::iter::repeat_n(255, gap));
        if extra == 0 {
            t.rotate_right(1);
        }
        let d = gap + extra;
        for k in [d.saturating_sub(1).max(gap), d, d + 1] {
            let b = trial(&q, &t, k, k).unwrap();
            assert_eq!(b.lower, d.min(k + 1));
            assert!(b.upper >= d);
            if d <= k {
                assert_eq!(b.upper, d);
            }
        }
    }
}

#[test]
fn a_tight_displaced_band_can_prefer_vector_strips() {
    let q = vec![0; 8192];
    let t = vec![255; q.len() + 512];
    let tight = search(&q, &t, 512 + 128);
    assert_eq!(tight.is_none(), crate::kernel::x86_strips_available());
    let wide = search(&q, &t, 512 + STACK_SLACK + 1).unwrap();
    assert!(wide.upper >= t.len());
    assert!(wide.lower <= t.len());
}
