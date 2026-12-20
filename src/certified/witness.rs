//! Global seed evidence shared by partitioning and the adaptive corridor.
//! Each scan has its own cost horizon. Only a complete scan can prove absence.

use crate::AlignError;
use std::ops::Range;

pub(super) const SEED: usize = 8;
pub(super) const GROUP: usize = 4;

// A closed hull, not a list of occurrences. Only its actual extrema can
// propose cuts. Clipping a hull is safe for exclusion, not for proposing.
pub(super) struct Seed {
    pub(super) next: u16, // One-based collision chain; zero terminates it.
    pub(super) lo: i32,
    pub(super) hi: i32,
}

// Split any competitor at seed boundaries, charging target-only steps once.
// For s whole seeds and cost <= k, A(j) = j - edits through j seeds rises by
// at most one and ends >= s-k. For each r=0..=s-k-GROUP take the last j with
// A(j)=r. Later values exceed r. Thus these distinct starts leave >= GROUP
// seeds and every subsequent nonempty prefix costs less than its seed count:
// first seed exact, next <= 1, next GROUP-1 together <= GROUP-1.
fn possible(q: &[u8], t: &[u8]) -> Result<bool, AlignError> {
    // The first post-witness seed must fit one edit, independently of
    // the three-edit allowance across the full 24-byte continuation.
    if t.len() >= 9 {
        let x = u64::from_le_bytes(*q.first_chunk().unwrap());
        let y = u64::from_le_bytes(*t.first_chunk().unwrap());
        if x != y && !one(x, y, t[8]) {
            return Ok(false);
        }
        if let Some(tail) = t.get(..24) {
            let differences = |a: &[u8], b: &[u8]| {
                let x = u64::from_le_bytes(*a.first_chunk().unwrap());
                let y = u64::from_le_bytes(*b.first_chunk().unwrap());
                changed(x ^ y)
            };
            // A diagonal script is sufficient, not required.
            if changed(x ^ y)
                + differences(&q[8..], &tail[8..])
                + differences(&q[16..], &tail[16..])
                <= 3
            {
                return Ok(true);
            }
        }
    }
    Ok(crate::prefix_distance_at_most(q, t, GROUP - 1)?.is_some())
}

#[inline]
fn changed(x: u64) -> u32 {
    let low = 0x7f7f_7f7f_7f7f_7f7f;
    (((x & low) + low | x) & !low).count_ones()
}

#[inline]
fn one(x: u64, y: u64, extra: u8) -> bool {
    // Cancel the common prefix, then try the three possible single
    // edits. Comparing shifted suffixes includes a gap in the final byte.
    let first = (x ^ y).trailing_zeros() & !7;
    let from = u64::MAX << first;
    let after = from << 8;
    (x ^ y) & after == 0
        || (x ^ (y << 8)) & after == 0
        || (x ^ ((y >> 8) | (u64::from(extra) << 56))) & from == 0
}

#[cfg(test)]
#[test]
fn every_last_byte_and_shift_of_a_witness_continuation() {
    use crate::certified::tests::scalar_row;
    for i in 0..256u32 {
        let a = std::array::from_fn::<_, 8, _>(|k| if i >> k & 1 == 0 { 0u8 } else { 255 });
        let x = u64::from_le_bytes(a);
        for j in 0..512u32 {
            let b = std::array::from_fn::<_, 9, _>(|k| if j >> k & 1 == 0 { 0u8 } else { 255 });
            let y = u64::from_le_bytes(*b.first_chunk().unwrap());
            assert_eq!(changed(x ^ y), (i ^ (j & 255)).count_ones());
            assert_eq!(
                x == y || one(x, y, b[8]),
                scalar_row(&a, &b).into_iter().min().unwrap() <= 1
            );
        }
    }
}

const HASH: u64 = 0x9e37_79b9_7f4a_7c15;

pub(super) fn bucket(word: &[u8], shift: u32) -> usize {
    let x = u64::from_le_bytes(*word.first_chunk().unwrap());
    (x.wrapping_mul(HASH) >> shift) as usize
}

fn pair_bucket(word: &[u8], shift: u32) -> usize {
    let x = u64::from_le_bytes(*word.first_chunk().unwrap());
    let y = u64::from_le_bytes(*word[SEED..].first_chunk().unwrap());
    // Offset the second seed by a non-byte rotation so that equal bit
    // positions of a two-symbol alphabet need not cancel.
    ((x ^ y.rotate_left(17)).wrapping_mul(HASH) >> shift) as usize
}

// Bits 1 and 2 distinguish A,C,G,T. Pack adjacent pairs into nibbles,
// then gather the four nibbles into a single 16-bit address. This is only
// a hash: verify literal bytes even when the query looks like DNA.
fn address(word: &[u8]) -> usize {
    let x = u64::from_le_bytes(*word.first_chunk().unwrap()) >> 1;
    let pairs = (x & 0x0003_0003_0003_0003) | ((x >> 6) & 0x000c_000c_000c_000c);
    (pairs.wrapping_mul(0x0001_0010_0100_1000) >> 48) as usize
}

// Every visited diagonal z costs at least |z| + |m-n-z| over a full script.
pub(super) fn cone(n: usize, m: usize, limit: usize) -> (i32, i32) {
    debug_assert!(limit >= n.abs_diff(m));
    (
        -(((limit + n - m) / 2) as i32),
        ((limit + m - n) / 2) as i32,
    )
}

pub(super) struct Index {
    heads: Vec<u16>,
    rows: Vec<Seed>,
    visits: usize,
}

impl Index {
    fn new(count: usize, buckets: usize, visits: usize) -> Option<Self> {
        debug_assert!(count < u16::MAX as usize && buckets.is_power_of_two());
        let mut heads = Vec::new();
        let buckets = if count >= 4096 { 1 << 16 } else { buckets };
        heads.try_reserve_exact(buckets).ok()?;
        heads.resize(buckets, 0);
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).ok()?;
        Some(Self {
            heads,
            rows,
            visits,
        })
    }

    pub(super) fn for_partition(strip: usize) -> Option<Self> {
        let count = strip / SEED + 1 - GROUP;
        Self::new(count, (4 * count).next_power_of_two(), usize::MAX)
    }

    pub(super) fn witnesses(
        &mut self,
        q: &[u8],
        t: &[u8],
        range: Range<usize>,
        budget: usize,
    ) -> Option<&[Seed]> {
        self.scan::<false, false>(q, t, range, budget).ok()?
    }

    pub(super) fn adjacent(
        &mut self,
        q: &[u8],
        t: &[u8],
        range: Range<usize>,
        budget: usize,
    ) -> Option<&[Seed]> {
        self.scan::<false, true>(q, t, range, budget).ok()?
    }

    pub(super) fn for_prices(strip: usize, visits: usize) -> Option<Self> {
        let count = strip / SEED;
        Self::new(count, 2 * count, visits)
    }

    // Ordinary partition proposals use the entire strip envelope. For
    // pricing and adjacent pairs, retain only hits in each row's own cone.
    // The last GROUP-1 rows cannot start a witness. Count collision visits
    // even for them, and never expose an interrupted strip as evidence.
    fn scan<const PRICE: bool, const PAIR: bool>(
        &mut self,
        q: &[u8],
        t: &[u8],
        range: Range<usize>,
        limit: usize,
    ) -> Result<Option<&[Seed]>, AlignError> {
        let (lo, hi) = cone(q.len(), t.len(), limit);
        let left = range.start.saturating_add_signed(lo as isize);
        let right = (range.end + hi as usize).min(t.len());
        let quota = self
            .visits
            .min((if PRICE { 4 } else { 2 }) * (right - left));
        let mut work = quota;
        let count = range.len() / SEED - if PRICE { 0 } else { GROUP - 1 };
        // A partial final strip keeps its original hash and collision quota.
        // Reusing capacity must not change a refusal into a different scan.
        let width = if !PRICE && count < 4096 {
            (4 * count).next_power_of_two()
        } else {
            self.heads.len()
        };
        let heads = &mut self.heads[..width];
        let shift = 64 - heads.len().ilog2();
        // Sampling only chooses the hash, never the comparison alphabet.
        let length = if PAIR { 2 * SEED } else { SEED };
        let direct = !PAIR
            && shift == 48
            && q[range.clone()]
                .iter()
                .take(64)
                .all(|v| matches!(v, b'A' | b'C' | b'G' | b'T'));
        let hash = |word: &[u8]| {
            if PAIR {
                pair_bucket(word, shift)
            } else if direct {
                address(word)
            } else {
                bucket(word, shift)
            }
        };
        heads.fill(0);
        self.rows.clear();
        // Both partition scans omit the final GROUP-1 start rows,
        // leaving room for the second seed of each exact pair.
        for (i, word) in q[range.clone()].chunks_exact(SEED).take(count).enumerate() {
            let word = if PAIR {
                let start = range.start + i * SEED;
                &q[start..start + length]
            } else {
                word
            };
            let head = &mut heads[hash(word)];
            self.rows.push(Seed {
                next: *head,
                lo: i32::MAX,
                hi: i32::MIN,
            });
            *head = i as u16 + 1;
        }
        let mut complete = true;
        'scan: for (offset, word) in t[left..right].windows(length).enumerate() {
            let j = left + offset;
            let mut link = heads[hash(word)];
            while link != 0 {
                if work == 0 {
                    complete = false;
                    break 'scan;
                }
                work -= 1;
                let index = link as usize - 1;
                let seed = &mut self.rows[index];
                link = seed.next;
                let i = range.start + index * SEED;
                let z = j as i32 - i as i32;
                if (PRICE || PAIR) && (i + GROUP * SEED > range.end || z < lo || z > hi) {
                    continue;
                }
                if word != &q[i..i + length]
                    || !PAIR && !possible(&q[i + SEED..i + SEED * GROUP], &t[j + SEED..])?
                {
                    continue;
                }
                seed.lo = seed.lo.min(z);
                seed.hi = seed.hi.max(z);
            }
        }
        count!(witness_visits: quota - work);
        self.visits -= quota - work;
        Ok((complete && (!PRICE || work != 0)).then_some(&self.rows))
    }

    pub(super) fn prices(
        &mut self,
        q: &[u8],
        t: &[u8],
        range: Range<usize>,
        limit: usize,
    ) -> Result<Option<&[Seed]>, AlignError> {
        self.scan::<true, false>(q, t, range, limit)
    }
}
