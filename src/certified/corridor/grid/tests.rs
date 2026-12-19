use super::*;

// Independent signed horizontal and vertical inputs need not come from a
// paid origin. Include the mismatch-only padding when checking the bottom.
fn check(first: usize, lanes: usize, pad: usize, a: &[u8], sparse: bool) {
    let mut seed = 0x42da_c579_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let rows = lanes * W;
    let start = first * W;
    let t: Vec<_> = (0..start + rows - pad)
        .map(|j| {
            if sparse {
                // The high bit alone must not license a local carry.
                if j % 64 == 63 { 255 } else { 0 }
            } else {
                [0, 127, 193, 255][j % 4]
            }
        })
        .collect();
    let profile = Profile::new(&t).unwrap();
    let mut top = [RIGHT; STEP];
    for (i, h) in top[..a.len()].iter_mut().enumerate() {
        let sign = if i < 3 { i as u32 } else { next() % 3 };
        *h = H {
            p: u8::from(sign == 2),
            m: u8::from(sign == 0),
        };
    }
    let mut left = vec![DOWN; lanes];
    let mut dp = vec![50_000_i32; rows + 1];
    for i in 0..rows {
        // A minus supplied on an absent first column crosses a whole
        // register and then another group. New lanes are paid extensions.
        let value = if sparse || i >= (lanes / 2) * W {
            1
        } else {
            (next() % 3) as i32 - 1
        };
        let bit = 1u128 << (i % W);
        if value <= 0 {
            left[i / W].p &= !bit;
        }
        if value < 0 {
            left[i / W].m |= bit;
        }
        dp[i + 1] = dp[i] + value;
    }
    // Recovery uses a paid top row. Check intermediate columns too, not
    // only the final boundary; initial garbage may be an earlier refill.
    let stale = V { p: 0, m: u128::MAX };
    let mut tile = vec![stale; (a.len() + 1) * lanes];
    tile[..lanes].copy_from_slice(&left);
    profile.record(a, first, lanes, &mut tile);
    let mut prior = left.clone();
    for (i, &v) in a.iter().enumerate() {
        profile.column(v, first, &mut prior, RIGHT);
        assert_eq!(&tile[(i + 1) * lanes..(i + 2) * lanes], prior);
    }
    let mut expected = top;
    for (&col, h) in a.iter().zip(&mut expected) {
        let mut diag = dp[0];
        let old = dp[rows];
        dp[0] += h.value();
        for i in 0..rows {
            let before = dp[i + 1];
            let mismatch = i32::from(t.get(start + i) != Some(&col));
            dp[i + 1] = (diag + mismatch).min(1 + before.min(dp[i]));
            diag = before;
        }
        *h = H {
            p: u8::from(dp[rows] > old),
            m: u8::from(dp[rows] < old),
        };
    }
    let mut packed = left.clone();
    let mut bottom = top;
    profile.packed(a, first, &mut packed, &mut bottom);
    for (i, pair) in dp.windows(2).enumerate() {
        let v = packed[i / W];
        let bit = 1u128 << (i % W);
        assert_eq!(
            (v.p & bit != 0, v.m & bit != 0),
            (pair[1] > pair[0], pair[1] < pair[0])
        );
    }
    let bits = |d: H| (d.p, d.m);
    assert_eq!(bottom.map(bits), expected.map(bits));
    for split in [0, 1, lanes / 2, lanes - 1, lanes] {
        let mut edge = left.clone();
        let mut h = top;
        if split != 0 {
            profile.fill(a, first, &mut edge[..split], &mut h);
        }
        if split != lanes {
            profile.fill(a, first + split, &mut edge[split..], &mut h);
        }
        assert_eq!(edge, packed, "split={split} lanes={lanes} pad={pad}");
        assert_eq!(
            h.map(bits),
            expected.map(bits),
            "split={split} lanes={lanes} pad={pad}"
        );
    }
}

#[test]
fn signed_edges_and_incremental_extensions_match_scalar_and_packed() {
    let mut a: Vec<u8> = [0, 127, 193, 255].into_iter().cycle().take(STEP).collect();
    for (lanes, pad, n) in [
        (2, 0, 1),
        (4, 65, 9),
        (5, 1, 32),
        (6, 127, 33),
        (7, 64, 127),
        (8, 0, STEP),
        (11, 63, 113),
        (16, 0, 17),
        (33, 3, 63),
    ] {
        check(3, lanes, pad, &a[..n], false);
    }
    a[0] = 42;
    for sparse in [false, true] {
        // Either a truly sparse target or a dense target with an unknown
        // symbol; in both cases the top minus must be propagated exactly.
        check(1, 17, 37, &a[..129], sparse);
    }
    check(2, 13, 0, &[255; 65], true);
}
