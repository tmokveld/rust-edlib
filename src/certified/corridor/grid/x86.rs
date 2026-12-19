//! Complete groups of signed 128-row lanes. An unfinished group continues
//! with the packed kernel and these exact horizontal output deltas.

#[cfg(feature = "avx512")]
use super::STEP;
use super::{H, Profile, V};

fn dense(p: &Profile, first: usize, n: usize) -> bool {
    p.eq.chunks_exact(p.words).skip(1).all(|row| {
        row[first..first + n]
            .iter()
            .all(|&e| (e as u64) << 1 != 0 && ((e >> 64) as u64) << 1 != 0)
    })
}

pub(super) fn prefix(p: &Profile, a: &[u8], first: usize, v: &mut [V], h: &mut [H]) -> usize {
    if a.len() < 8 || v.len() < 2 {
        return 0;
    }
    // SAFETY: the run-time tests cover both processor and OS support.
    #[cfg(feature = "avx512")]
    if v.len() >= 4 && is_x86_feature_detected!("avx512f") {
        return unsafe { wide(p, a, first, v, h) };
    }
    #[cfg(feature = "avx2")]
    if v.len() >= 4 && is_x86_feature_detected!("avx2") {
        let done = v.len() & !1;
        // A signed top edge can inject a minus even on an unknown symbol.
        // Only use local carries with a low-63 match in every used word.
        let local = a.iter().all(|&x| p.offsets[x as usize] != 0) && dense(p, first, done);
        let active = &mut v[..done];
        unsafe {
            if local {
                narrow::<true>(p, a, first, active, h)
            } else {
                narrow::<false>(p, a, first, active, h)
            }
        }
        return done;
    }
    0
}

#[cfg(feature = "avx2")]
#[target_feature(enable = "avx2")]
fn narrow<const LOCAL: bool>(
    profile: &Profile,
    a: &[u8],
    first: usize,
    v: &mut [V],
    h: &mut [H],
) {
    use crate::kernel::signs256;
    use std::arch::x86_64::{_mm256_extract_epi64, _mm256_set1_epi64x};

    // Keep a full vector as the carry between groups. Pair columns to
    // amortize transposition without extracting lanes in the inner loop.
    let (pairs, tail) = a.as_chunks::<2>();
    let (carries, rest) = h.as_chunks_mut::<2>();
    for (cols, hs) in pairs.iter().zip(carries) {
        let [x, y] = cols.map(|symbol| {
            let start = profile.offsets[symbol as usize] + first;
            profile.eq[start..start + v.len()].as_chunks::<2>().0
        });
        let [mut left, mut right] = hs.map(|d| {
            (_mm256_set1_epi64x(i64::from(d.p)), _mm256_set1_epi64x(i64::from(d.m)))
        });
        for ((group, s), t) in v.as_chunks_mut::<2>().0.iter_mut().zip(x).zip(y) {
            let mut p = group.map(|w| w.p);
            let mut m = group.map(|w| w.m);
            signs256::<LOCAL>(&mut p, &mut m, s, &mut left);
            signs256::<LOCAL>(&mut p, &mut m, t, &mut right);
            for j in 0..2 {
                group[j] = V { p: p[j], m: m[j] };
            }
        }
        *hs = [left, right].map(|(p, m)| H {
            p: _mm256_extract_epi64::<3>(p) as u8,
            m: _mm256_extract_epi64::<3>(m) as u8,
        });
    }
    for (&symbol, d) in tail.iter().zip(rest) {
        *d = profile.column(symbol, first, v, *d);
    }
}

#[cfg(feature = "avx512")]
#[target_feature(enable = "avx512f")]
fn wide(profile: &Profile, a: &[u8], first: usize, v: &mut [V], h: &mut [H]) -> usize {
    use crate::kernel::signs512;

    const N: usize = 4;
    let (groups, _) = v.as_chunks_mut::<N>();
    let mut rows = [0; STEP];
    let rows = &mut rows[..a.len()];
    let mut known = true;
    for (&symbol, r) in a.iter().zip(&mut *rows) {
        let offset = profile.offsets[symbol as usize];
        *r = offset + first;
        known &= offset != 0;
    }
    for (i, group) in groups.iter_mut().enumerate() {
        let mut p = group.map(|w| w.p);
        let mut m = group.map(|w| w.m);
        // Unlike an anchored pass the top can supply a minus even on an
        // unknown row. Require a low-63 match in *both* halves of every
        // used mask before treating high carries as word-local.
        let local = known && dense(profile, first + i * N, N);
        for (&r, d) in rows.iter().zip(&mut *h) {
            let eq = profile.eq[r + i * N..].first_chunk::<N>().unwrap();
            let top = (d.p, d.m);
            (d.p, d.m) = if local {
                signs512::<true>(&mut p, &mut m, eq, top)
            } else {
                signs512::<false>(&mut p, &mut m, eq, top)
            };
        }
        for j in 0..N {
            group[j] = V { p: p[j], m: m[j] };
        }
    }
    groups.len() * N
}
