#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_edlib::{InfixQuery, ShortInfixBatch, ShortOverhang};
use rust_edlib_fuzz::{Input, common::endpoint_scores};
use std::ops::ControlFlow::{Break, Continue};

fn batch(input: &Input<'_>, k: usize, scores: &[usize]) {
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let reverse: Vec<_> = q.iter().rev().copied().collect();
    let patterns = [q, &reverse];
    // Cross both lane widths, including a partial final group and duplicates.
    let count = [2, 3, 9, 17][usize::from(input.flags & 3)];
    let queries: Vec<_> = patterns.into_iter().cycle().take(count).collect();
    let batch = ShortInfixBatch::with_equalities(&queries, pairs).unwrap();
    let other = endpoint_scores(&reverse, t, pairs, 0.0, Some(0));
    let rows = [scores, &other];
    let hits = |i: usize| {
        rows[i % 2]
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, s)| s <= k)
    };
    // Lanes may interleave, but no lane may skip, reorder or repeat a hit.
    let mut expected: Vec<_> = (0..count).map(hits).collect();
    let flow = batch.endpoints_at_most(t, k, |i, end, score| {
        assert_eq!(expected[i].next(), Some((end, score)));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert!(expected.iter_mut().all(|it| it.next().is_none()));

    let index = input.limit % count;
    let mut single = hits(index);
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
    for suffix in [false, true] {
        let range = if suffix {
            t.len() + 1..=rows[0].len() - 1
        } else {
            1..=t.len().min(q.len().saturating_add(k))
        };
        let mut expected: Vec<_> = (0..count)
            .map(|i| {
                let row = &rows[i % 2];
                range
                    .clone()
                    .filter_map(move |end| (row[end] <= k).then_some((end, row[end])))
            })
            .collect();
        let visit = |i: usize, end, score| {
            assert_eq!(expected[i].next(), Some((end, score)));
            Continue(())
        };
        let flow = if suffix {
            batch.overhang_suffix_at_most(t, k, &edge, visit)
        } else {
            batch.overhang_prefix_at_most(t, k, &edge, visit)
        };
        assert_eq!(flow, Ok(Continue(())));
        assert!(expected.iter_mut().all(|it| it.next().is_none()));
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(input) = Input::parse(data) else {
        return;
    };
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
        batch(&input, k, &scores);
    }
});
