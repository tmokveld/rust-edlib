//! Transpose only the unresolved queries for a long extension. The ordinary
//! profile and branch layout remain usable by push and by small extensions.

use super::{BITS, CHECKPOINT, IncrementalGlobal};

pub(super) fn capacity(profile: &IncrementalGlobal, active: usize, bytes: usize) -> Option<usize> {
    // Amortize the gather over at least one block and several visits per
    // symbol row. The caller has at least one unresolved query.
    if !profile.short || bytes < CHECKPOINT {
        return None;
    }
    let count = match profile.field {
        8 | 16 if BITS / profile.field >= 4 && active >= BITS / profile.field => {
            2 * BITS / profile.field
        }
        // Keep independent chains in flight when only part of a wider
        // group survives. The vectorized loop over a dense group is ahead
        // until about half of its queries have settled.
        0 if active >= 3 && active <= profile.width / 2 => 4,
        _ => return None,
    };
    (bytes >= 4 * (profile.masks.len() / profile.width)).then_some(count)
}

pub(super) fn extend(
    profile: &IncrementalGlobal,
    data: &mut [usize],
    start: usize,
    bytes: &[u8],
) -> usize {
    match profile.field {
        8 => run::<8, 2>(profile, data, start, bytes),
        16 => run::<16, 2>(profile, data, start, bytes),
        0 => run::<BITS, 4>(profile, data, start, bytes),
        _ => unreachable!(),
    }
}

fn run<const W: usize, const N: usize>(
    profile: &IncrementalGlobal,
    data: &mut [usize],
    start: usize,
    bytes: &[u8],
) -> usize {
    let (scores, planes) = data.split_at_mut(profile.width);
    let (positive, negative) = planes.split_at_mut(profile.width);
    let end = start + bytes.len();
    let fields = BITS / W;
    let field = usize::MAX >> (BITS - W);
    let one = usize::MAX / field;
    let low = if W == BITS {
        usize::MAX
    } else {
        !(one << (W - 1))
    };
    // Row zero covers absent bytes; even a full alphabet fits on the stack.
    let mut rows = [[0usize; N]; 257];
    let mut indices = [0; 2 * BITS / 8];
    let mut queries = profile.queries.iter();
    let mut active = 0;
    loop {
        let mut count = 0;
        for q in queries.by_ref() {
            if start.checked_sub(q.len) == Some(scores[q.index]) {
                scores[q.index] += bytes.len();
                continue;
            }
            indices[count] = q.index;
            count += 1;
            if count == N * fields {
                break;
            }
        }
        if count == 0 {
            return active;
        }
        let lanes = &indices[..count];
        // Right alignment leaves leading zero gradients. They pass the +1
        // boundary through unchanged and contribute to neither population.
        let gather = |source: &[usize]| {
            let mut words = [0; N];
            for (k, &i) in lanes.iter().enumerate() {
                words[k / fields] |= source[i] >> (k % fields * W);
            }
            words
        };
        let mut p = gather(positive);
        let mut m = gather(negative);
        let mut live = [0; N];
        for (k, &i) in lanes.iter().enumerate() {
            let mask = usize::MAX << (BITS - profile.queries[i].len);
            live[k / fields] |= mask >> (k % fields * W);
        }
        for (dst, src) in rows
            .iter_mut()
            .zip(profile.masks.chunks_exact(profile.width))
        {
            *dst = gather(src);
        }
        for block in bytes.chunks(CHECKPOINT) {
            for &byte in block {
                let eq = rows[profile.indices[byte as usize] as usize];
                for i in 0..N {
                    // Clear BOTH addends' field tops to isolate incoming
                    // carries. With one field, wrapping alone suffices.
                    let a = p[i] & low;
                    let b = a & eq[i];
                    let carry = a ^ b ^ a.wrapping_add(b);
                    let ph = m[i] | !(p[i] | eq[i] | carry);
                    let shifted = (ph << 1) | one;
                    let x = eq[i] | m[i];
                    p[i] = carry | !(shifted | x);
                    m[i] = shifted & x;
                }
            }
            // A fully negative field is a fixed point for every input.
            // Stop reading the target as soon as all words are settled.
            if m == live {
                break;
            }
        }
        for (k, &i) in lanes.iter().enumerate() {
            let shift = k % fields * W;
            let high = field << (BITS - W);
            positive[i] = (p[k / fields] << shift) & high;
            negative[i] = (m[k / fields] << shift) & high;
            let minus = negative[i].count_ones() as usize;
            let plus = positive[i].count_ones() as usize;
            // D + minus = end + plus and plus + minus <= m. The length
            // lower bound m <= D + end gives minus <= end. Subtract first
            // so no intermediate can exceed max(m, end), even at usize::MAX.
            scores[i] = end - minus + plus;
            active += usize::from(minus != profile.queries[i].len);
        }
    }
}
