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

#[test]
fn a_wide_displacement_forecast_stops_after_a_single_failed_trial() {
    let q: Vec<_> = (0..16384).map(|i| (i % 251) as u8).collect();
    let gap = 512;
    let mut t = [vec![255; gap], q.clone()].concat();
    // The ninth mismatch follows a relatively quiet prefix. Charging the
    // known gap still leaves a forecast wider than the stack trial.
    for j in 0..=8 {
        t[gap + j * 112] = 255;
    }
    t[gap + q.len() - 300..].fill(255);
    let d = gap + 9 + 300;
    let b = search(&q, &t, t.len()).unwrap();
    assert_eq!(b.lower, gap + 9);
    assert!(b.upper >= d);
    // Each 255 needs its own edit, and our script attains the sum.
    assert_eq!(crate::distance(&q, &t), Ok(d));
    for k in [d - 1, d, 2 * d] {
        assert_eq!(
            crate::distance_at_most(&q, &t, k),
            Ok((d <= k).then_some(d))
        );
    }
}

#[test]
fn a_single_gap_can_tighten_myers_or_close_the_last_stack_layer() {
    let n = 16384;
    let gap = 768;
    let mut seed = 0xbcde_3412_7839_ada7u64;
    let q: Vec<_> = (0..n)
        .map(|_| {
            seed ^= seed << 7;
            seed ^= seed >> 17;
            seed ^= seed << 39;
            (seed >> 28) as u8 & 1
        })
        .collect();
    // Every new 255 needs its own edit. A burst makes poor progress in
    // the pilot, so pass the feasible price on without a full stack trial.
    let mut t = q.clone();
    t[..STACK_SLACK - 1].fill(255);
    t[n - 1] = 255;
    t.splice(n / 2..n / 2, std::iter::repeat_n(255, gap));
    let d = gap + STACK_SLACK;
    let b = search(&q, &t, t.len()).unwrap();
    assert_eq!(b.lower, gap + 9);
    assert_eq!(b.upper, d);
    assert_eq!(crate::distance(&q, &t), Ok(d));

    // A cutoff can itself give a wide second cone, without a script.
    // It is not an upper bound on the true distance.
    let k = gap + n / 128;
    let bounded = search(&q, &t, k).unwrap();
    assert_eq!(bounded.lower, gap + 9);
    assert!(bounded.upper > k);
    assert_eq!(crate::distance_at_most(&q, &t, k), Ok(None));

    // Distributed changes let the pilot advance. A second trial can
    // prove the script optimal even one edit beyond the stack limit.
    let mut t = q.clone();
    for i in 0..=STACK_SLACK {
        t[i * (n - 1) / STACK_SLACK] = 255;
    }
    t.splice(n / 2..n / 2, std::iter::repeat_n(255, gap));
    let b = search(&q, &t, t.len()).unwrap();
    assert_eq!((b.lower, b.upper), (d + 1, d + 1));
    assert_eq!(crate::distance_at_most(&q, &t, d), Ok(None));
    assert_eq!(crate::distance_at_most(&q, &t, d + 1), Ok(Some(d + 1)));
}

#[test]
fn failed_progress_allows_a_sparse_alphabet_to_use_the_script_price() {
    let n = 16_384;
    let gap = 768;
    for (modulus, periodic) in [(2, false), (2, true), (193, false)] {
        let mut seed = 0x5851_f42d_4c95_7f2d_u64;
        let q: Vec<_> = (0..n)
            .map(|i| {
                seed ^= seed << 7;
                seed ^= seed >> 17;
                seed ^= seed << 39;
                let value = if periodic { i } else { (seed >> 24) as usize };
                (value % modulus) as u8
            })
            .collect();
        assert_eq!(frequent_matches(&q), modulus == 2);
        let mut mixed = q.clone();
        for (i, b) in mixed[..128].iter_mut().enumerate() {
            *b = if modulus == 2 { i as u8 } else { 0 };
        }
        assert_eq!(frequent_matches(&mixed), modulus == 2);
        let mut t = q.clone();
        t[..STACK_SLACK - 1].fill(255);
        t[n - 1] = 255;
        t.splice(n / 2..n / 2, std::iter::repeat_n(254, gap));
        // Every 254 and 255 is absent from q. The script attains the
        // independent lower bound for both extension schedules.
        let d = gap + STACK_SLACK;
        let bounds = search(&q, &t, t.len()).unwrap();
        assert_eq!(bounds.upper, d);
        // Alternating bytes can realign on an earlier diagonal and
        // make good pilot progress even before the inserted run.
        let declined = !periodic && (modulus == 2 || crate::kernel::x86_strips_available());
        assert_eq!(bounds.lower, if declined { gap + 9 } else { d });
        assert_eq!(crate::distance(&t, &q), Ok(d));
        assert_eq!(crate::distance_at_most(&q, &t, d - 1), Ok(None));
        assert_eq!(crate::distance_at_most(&t, &q, d), Ok(Some(d)));
    }
}

#[test]
fn a_long_shift_can_look_like_progress_on_a_binary_alphabet() {
    let n = 8192;
    let gap = 896;
    let excess = 96;
    let mut seed = 0x6649_4035_a031_8309u64;
    let q: Vec<_> = (0..n)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 63) as u8
        })
        .collect();
    let mut t = q.clone();
    t[..excess - 1].fill(255);
    t[n - 1] = 255;
    t.splice(n / 2..n / 2, std::iter::repeat_n(254, gap));
    // The first eight excess edits cannot repair the entire burst.
    // The mandatory insertions can nevertheless match a long prefix.
    let pilot = trial(&q, &t, gap + 8, t.len()).unwrap();
    let done = n - (pilot.upper - (gap + 8));
    assert!((n / 16..gap + gap / 2).contains(&done), "{done}");
    let d = gap + excess;
    let b = search(&q, &t, t.len()).unwrap();
    assert_eq!((b.lower, b.upper), (gap + 9, d));
    // Each 254 and 255 needs one edit and the construction attains d.
    assert_eq!(crate::distance(&q, &t), Ok(d));
    assert_eq!(crate::distance_at_most(&q, &t, d - 1), Ok(None));
    assert_eq!(crate::distance_at_most(&t, &q, d), Ok(Some(d)));
}

#[test]
fn a_short_sparse_burst_can_pay_even_beside_x86_strips() {
    let n = 16_384;
    let gap = 768;
    let mut seed = 0x6649_4035_a031_8309u64;
    let q: Vec<_> = (0..n)
        .map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) % 193) as u8
        })
        .collect();
    // Compare price bounds either side of one reach per four words.
    for excess in [n / 256, n / 256 + 1] {
        let mut t = q.clone();
        t[..excess - 1].fill(255);
        t[n - 1] = 255;
        t.splice(n / 2..n / 2, std::iter::repeat_n(254, gap));
        let d = gap + excess;
        let pilot = trial(&q, &t, gap + 8, t.len()).unwrap();
        assert!(n - (pilot.upper - (gap + 8)) < n / 16);
        let b = search(&q, &t, t.len()).unwrap();
        let defer = crate::kernel::x86_strips_available() && excess > n / 256;
        assert_eq!(b.lower, if defer { gap + 9 } else { d });
        assert_eq!(b.upper, d);
        assert_eq!(crate::distance(&q, &t), Ok(d));
        assert_eq!(crate::distance_at_most(&q, &t, d - 1), Ok(None));
        assert_eq!(crate::distance_at_most(&t, &q, d), Ok(Some(d)));
    }
}

#[test]
fn loose_cutoff_can_pay_for_a_capped_displacement_forecast() {
    let n = 32768;
    let gap = 512;
    let q: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
    let mut t = q.clone();
    let excess = 161;
    for i in 0..excess {
        t[i * (n - 1) / (excess - 1)] = 255;
    }
    for at in [2 * n / 3, n / 3] {
        t.splice(at..at, std::iter::repeat_n(254, gap / 2));
    }
    // Every 254 and 255 needs its own edit. This script attains the sum.
    let d = gap + excess;
    let k = 4 * (gap + STACK_SLACK);
    let pilot = trial(&q, &t, gap + 8, k).unwrap();
    let done = n - (pilot.upper - (gap + 8));
    assert!((n.div_ceil(24)..n / 16).contains(&done), "{done}");
    assert_eq!(search(&q, &t, k - 1).unwrap().lower, gap + 9);
    let b = search(&q, &t, k).unwrap();
    assert_eq!((b.lower, b.upper), (d, d));

    // The same early progress can precede a dense tail. The speculative
    // miss can raise the lower bound but cannot reject the full request.
    let mut burst = t.clone();
    let middle = n / 2;
    burst[middle..middle + 512].fill(255);
    let price = burst.iter().filter(|&&x| x >= 254).count();
    let b = search(&q, &burst, k).unwrap();
    assert_eq!(b.lower, gap + STACK_SLACK + 1);
    assert!(b.upper >= price);
    for (target, score) in [(&t, d), (&burst, price)] {
        for (a, b) in [(&q, target), (target, &q)] {
            for cutoff in [score - 1, score, k - 1, k, usize::MAX] {
                assert_eq!(
                    crate::distance_at_most(a, b, cutoff),
                    Ok((cutoff >= score).then_some(score))
                );
            }
        }
    }
}
