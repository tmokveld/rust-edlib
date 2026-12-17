//! Current-source prepared-search checks, including strict native audits.
use super::common::endpoint_scores;
use rust_edlib::{EqualityPair, InfixQuery};
use std::ops::ControlFlow::{Break, Continue};

pub(super) fn exercise() {
    check(false);
    check(true);
}

// One pass begins at eight words, grows to sixteen, shrinks and regrows.
// A backend chosen solely by the query length misses the first transition.
pub(super) fn moving_band() {
    let query = [b'A'; 1024];
    let mut text = [b'B'; 3200];
    text[64..1088].fill(b'A');
    text[2176..].fill(b'A');
    let scores = endpoint_scores(&query, &text, &[], 0.0, Some(0));
    let mut hits = scores
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, d)| d <= 511);
    let mut prepared = InfixQuery::new(&query).unwrap();
    let flow = prepared.endpoints_at_most(&text, 511, |end, score| {
        assert_eq!(hits.next(), Some((end, score)));
        Continue(())
    });
    assert_eq!(flow, Ok(Continue(())));
    assert_eq!(hits.next(), None);
}

fn check(sparse: bool) {
    let pairs = [
        EqualityPair::new(255, 0),
        EqualityPair::new(255, 128),
        EqualityPair::new(1, 254),
    ];
    // In the sparse case the first column matches only bit zero. Its carry
    // crosses empty words and multiple registers. Both end in a partial word.
    let mut query = [0; 4097];
    query[0] = u8::from(sparse);
    // Two runs of 2049 matches, separated by a whole query of misses. The
    // 128s must not match 0 via 255. The band can shrink and grow again.
    let mut text = [128; 2049 + 4097 + 2049];
    for start in [0, 2049 + 4097] {
        text[start] = if sparse { 254 } else { 255 };
        text[start + 1..start + 2049].fill(255);
    }
    let scores = endpoint_scores(&query, &text, &pairs, 0.0, Some(0));
    let d = *scores.iter().min().unwrap();
    assert_eq!(d, 2048);
    let mut prepared = InfixQuery::with_equalities(&query, &pairs).unwrap();
    assert_eq!(prepared.distance(&text), Ok(d));
    // Stop inside the first run of tied ends, then reuse the same scratch
    // for a miss, the exact cutoff, wider bands and the empty-prefix hit.
    let hits = |k| {
        scores
            .iter()
            .copied()
            .enumerate()
            .filter(move |&(_, s)| s <= k)
    };
    let mut expected = hits(d);
    let flow = prepared.endpoints_at_most(&text, d, |end, score| {
        assert_eq!(expected.next(), Some((end, score)));
        assert!(end <= 3073);
        if end == 3073 { Break(()) } else { Continue(()) }
    });
    assert_eq!(flow, Ok(Break(())));
    for k in [d - 1, d, d + 1, 4096, usize::MAX] {
        assert_eq!(
            prepared.distance_at_most(&text, k),
            Ok((d <= k).then_some(d))
        );
        let mut expected = hits(k);
        let flow = prepared.endpoints_at_most(&text, k, |end, score| {
            assert_eq!(expected.next(), Some((end, score)), "k={k}");
            Continue(())
        });
        assert_eq!(flow, Ok(Continue(())));
        assert_eq!(expected.next(), None, "k={k}");
    }
}
