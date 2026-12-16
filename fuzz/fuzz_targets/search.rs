#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_edlib::{InfixQuery, ShortInfixBatch, ShortOverhang};
use rust_edlib_fuzz::{Input, common::endpoint_scores};
#[path = "../../tests/common/batch.rs"]
mod oracle;
use oracle::check_batch;
use std::ops::ControlFlow::{Break, Continue};

fn batch(input: &Input<'_>, k: usize, scores: &[usize]) {
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let reverse: Vec<_> = q.iter().rev().copied().collect();
    let patterns = [q, &reverse];
    // Keep the original four counts and add full vectors and full groups.
    // Vary the pattern at each power-of-two boundary so swapping adjacent
    // vectors is observable without computing a DP row for every duplicate.
    let counts = if input.flags & 0x80 == 0 {
        [2, 3, 9, 17]
    } else {
        [4, 5, 8, 16]
    };
    let mut count = counts[usize::from(input.flags & 3)];
    if q.len() <= 16 && input.flags & 0x80 != 0 {
        // Cross the 32- and 64-lane packed rows too. The reference still
        // needs just two scalar rows, regardless of the number of lanes.
        count = [31, 33, 64, 65][usize::from(input.flags & 3)];
    }
    let pattern = |i: usize| i.count_ones() as usize & 1;
    let queries: Vec<_> = (0..count).map(|i| patterns[pattern(i)]).collect();
    let batch = ShortInfixBatch::with_equalities(&queries, pairs).unwrap();
    let other = endpoint_scores(&reverse, t, pairs, 0.0, Some(0));
    let rows = [scores, &other];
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
    let rows = patterns.map(|p| endpoint_scores(p, t, pairs, cost, cap));
    let lanes = (0..count).map(|i| rows[pattern(i)].as_slice());
    check_batch(&batch, t, k, lanes, Some(&edge));
}

fn search(input: &Input<'_>) {
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let scores = endpoint_scores(q, t, pairs, 0.0, Some(0));
    let d = *scores.iter().min().unwrap();
    let k = input.cutoff(d).unwrap_or(usize::MAX);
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
    if (1..=64).contains(&q.len()) {
        batch(input, k, &scores);
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(mut input) = Input::parse(data) else {
        return;
    };
    search(&input);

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
