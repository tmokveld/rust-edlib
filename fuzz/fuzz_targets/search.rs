#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_edlib::{EqualityPair, InfixQuery, ShortInfixBatch, ShortOverhang};
use rust_edlib_fuzz::{Input, common::endpoint_scores};
#[path = "../../tests/common/incremental.rs"]
mod incremental_oracle;
#[path = "../../tests/common/batch.rs"]
mod oracle;
use oracle::check_batch;
use std::ops::ControlFlow::{Break, Continue};

fn batch(input: &Input<'_>, k: usize, scores: &[usize]) {
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let reverse: Vec<_> = q.iter().rev().copied().collect();
    // A period of three gives adjacent power-of-two groups different masks.
    // Reuse the scalar rows even for a full packed group plus a tail.
    let mut changed = [0; 64];
    let changed = &mut changed[..q.len()];
    changed.copy_from_slice(q);
    changed[input.limit % q.len()] ^= 255;
    let patterns = [q, &reverse, changed];
    let counts = match input.flags & 0xe0 {
        0x80 | 0xa0 if q.len() <= 16 => [31, 33, 64, 65],
        0x40 | 0x80 | 0xa0 => [4, 5, 8, 16],
        0xc0 | 0xe0 if q.len() <= 16 => [7, 15, 32, 63],
        0xc0 | 0xe0 => [1, 7, 15, 17],
        _ => [2, 3, 9, 17],
    };
    let count = counts[usize::from(input.flags & 3)];
    let pattern = |i: usize| i % patterns.len();
    let queries: Vec<_> = (0..count).map(|i| patterns[pattern(i)]).collect();
    let batch = ShortInfixBatch::with_equalities(&queries, pairs).unwrap();
    let mut other = [Vec::new(), Vec::new()];
    for (row, query) in other.iter_mut().zip(&queries[1..]) {
        *row = endpoint_scores(query, t, pairs, 0.0, Some(0));
    }
    let rows = [scores, &other[0], &other[1]];
    check_batch(&batch, t, k, (0..count).map(|i| rows[pattern(i)]), None);

    let index = input.limit % count;
    let mut single = rows[pattern(index)]
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, s)| s <= k);
    let flow = batch.query_endpoints_at_most(index, t, k, |end, score| {
        assert_eq!(single.next(), Some((end, score)));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert_eq!(single.next(), None);

    if input.flags & 0x20 == 0 {
        return;
    }
    let cost = f32::from(q[0] % 11) / 10.0;
    let cap = (input.flags & 0x40 != 0).then_some(input.limit);
    let edge = ShortOverhang::new(q.len(), cost, cap).unwrap();
    let mut rows = [const { Vec::new() }; 3];
    for (row, query) in rows.iter_mut().zip(&queries) {
        *row = endpoint_scores(query, t, pairs, cost, cap);
    }
    let lanes = (0..count).map(|i| rows[pattern(i)].as_slice());
    check_batch(&batch, t, k, lanes, Some(&edge));
}

fn prepared(q: &[u8], t: &[u8], pairs: &[EqualityPair], scores: &[usize], d: usize, k: usize) {
    let mut prepared = InfixQuery::with_equalities(q, pairs).unwrap();
    assert_eq!(prepared.distance(t), Ok(d));
    assert_eq!(prepared.distance_at_most(t, k), Ok((d <= k).then_some(d)));

    // Stop at the first optimum, then reuse the same scratch with a new cutoff.
    let mut first = scores.iter().position(|&s| s == d);
    let flow = prepared.endpoints_at_most(t, d, |end, score| {
        assert_eq!((first.take(), d), (Some(end), score));
        Break(())
    });
    assert_eq!(flow, Ok(Break(())));
    assert_eq!(first, None);
    let mut expected = scores.iter().copied().enumerate().filter(|&(_, s)| s <= k);
    let flow = prepared.endpoints_at_most(t, k, |end, score| {
        assert_eq!(expected.next(), Some((end, score)));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert_eq!(expected.next(), None);
}

fn incremental(input: &Input<'_>) {
    let q = input.query;
    let queries: Vec<_> = if input.flags & 0x20 == 0 {
        // Use equal-length windows or staggered suffixes. Overlap keeps
        // groups full even on short inputs, repeating lanes as needed.
        let count = 2 + usize::from(input.flags & 15);
        let span = (count - 1).min(q.len() / 2);
        (0..count)
            .map(|i| {
                let start = i % (span + 1);
                let end = if input.flags & 0x10 == 0 {
                    start + q.len() - span
                } else {
                    q.len()
                };
                &q[start..end]
            })
            .collect()
    } else if let Some((&separator, records)) = q.split_first() {
        // Independently mutable queries, including empty records.
        records.split(|&b| b == separator).take(17).collect()
    } else {
        Vec::new()
    };
    // Bound the prefix oracle even for 17 nearly full-length windows.
    let width: usize = queries.iter().map(|q| q.len() + 1).sum();
    let n = input.target.len().min(65_536 / width.max(1));
    incremental_oracle::compare(&queries, &input.target[..n], input.limit % (n + 1));
}

fn search(input: &Input<'_>) {
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let scores = endpoint_scores(q, t, pairs, 0.0, Some(0));
    let d = *scores.iter().min().unwrap();
    let k = input.cutoff(d).unwrap_or(usize::MAX);
    prepared(q, t, pairs, &scores, d, k);
    if (1..=64).contains(&q.len()) {
        batch(input, k, &scores);
    }
}

// W, shape, cutoff, repeating motif. A unique first-bit match propagates
// through every active word. Keep a wide band even on the optimum pass.
fn wide(shape: u8, cutoff: u8, motif: &[u8]) {
    let m = [4096, 4097, 4159, 4161][usize::from(shape & 3)];
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    let mut query = vec![0; m];
    query[0] = 1;
    let mut text = Vec::with_capacity(m);
    let mut scores = Vec::with_capacity(m + 1);
    scores.push(m);
    text.push(1);
    let mut d = m - 1;
    scores.push(d);
    // Each prefix is no longer than the query. All possible matches fit
    // on the diagonal; every other query byte needs an edit. This gives
    // every suffix optimum in linear time without a large DP rectangle.
    for (i, &byte) in motif.iter().cycle().take(m - 1).enumerate() {
        let symbol = match (i % 2, byte & 3) {
            (1, 0) => 0,
            (1, 1) => 255,
            (_, 2) => 3,
            _ => 128, // no transitive match through 255
        };
        text.push(symbol);
        d -= usize::from(matches!(symbol, 0 | 255));
        scores.push(d);
    }
    let k = match cutoff & 3 {
        0 => d - 1,
        1 => d,
        2 => d + 1,
        _ => usize::MAX,
    };
    prepared(&query, &text, &pairs, &scores, d, k);
}

fuzz_target!(|data: &[u8]| {
    let Some(mut input) = Input::parse(data) else {
        return;
    };
    search(&input);
    if input.flags & 0xc0 == 0x40 {
        incremental(&input);
    }
    if let [b'W', shape, cutoff, motif @ ..] = data
        && !motif.is_empty()
    {
        wide(*shape, *cutoff, motif);
    }

    // The one-byte split alone cannot reach the 16-word free-start kernel.
    // Occasionally exercise it with both literal and custom equality, at
    // the optimum or unbounded. Keep the scalar oracle below 100k cells.
    if input.flags & !0x14 == 0x40 && !input.query.is_empty() && !input.target.is_empty() {
        let query: Vec<_> = input
            .query
            .iter()
            .cycle()
            .take(961 + input.limit % 65)
            .enumerate()
            .map(|(i, &b)| if i % 32 < 4 { (i % 4) as u8 } else { b & 3 })
            .collect();
        let target: Vec<_> = input
            .target
            .iter()
            .cycle()
            .take(64 + input.target.len() % 33)
            .map(|&b| b & 7)
            .collect();
        input.query = &query;
        input.target = &target;
        search(&input);
    }
});
