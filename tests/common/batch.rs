/// Prepare each policy's independent scalar rows once for all cutoffs.
/// The fuzz harness supplies its own rows to reuse scores for duplicate lanes.
#[cfg(test)]
pub fn compare_batch(
    queries: &[&[u8]],
    targets: &[&[u8]],
    pairs: &[rust_edlib::EqualityPair],
    cost: f32,
    cap: Option<usize>,
    cutoffs: &[usize],
    include_infix: bool,
) {
    use crate::common::endpoint_scores;
    use rust_edlib::{ShortInfixBatch, ShortOverhang};

    let batch = ShortInfixBatch::with_equalities(queries, pairs).unwrap();
    let edge = ShortOverhang::new(batch.query_len(), cost, cap).unwrap();
    for &target in targets {
        let check = |policy, limit| {
            let rows: Vec<_> = queries
                .iter()
                .map(|q| endpoint_scores(q, target, pairs, cost, limit))
                .collect();
            for &k in cutoffs {
                check_batch(&batch, target, k, rows.iter().map(Vec::as_slice), policy);
            }
        };
        if include_infix {
            check(None, Some(0));
        }
        check(Some(&edge), cap);
    }
}

/// One scalar DP row per input position, including duplicates. Lanes may
/// interleave, but an interrupted search must not affect a complete restart.
pub fn check_batch<'a>(
    batch: &rust_edlib::ShortInfixBatch,
    target: &[u8],
    k: usize,
    rows: impl Iterator<Item = &'a [usize]> + Clone,
    edge: Option<&rust_edlib::ShortOverhang>,
) {
    use std::ops::ControlFlow::{Break, Continue};

    let (m, n) = (batch.query_len(), target.len());
    let check = |suffix: bool| {
        let mut expected = Vec::new();
        // Break immediately and again after a full 64-hit mask (or several
        // narrower masks). Check every prefix, then the complete restart.
        for stop in [Some(1), Some(64), None] {
            expected.clear();
            expected.extend(rows.clone().map(|row| {
                let ends = match edge {
                    None => 0..=n,
                    Some(_) if suffix => n + 1..=row.len() - 1,
                    Some(_) => 1..=n.min(m.saturating_add(k)),
                };
                ends.filter_map(move |end| (row[end] <= k).then_some((end, row[end])))
            }));
            let mut seen = 0usize;
            let visit = |i: usize, end, score| {
                assert_ne!(stop, Some(seen), "visited lane {i} after Break");
                assert_eq!(
                    expected[i].next(),
                    Some((end, score)),
                    "lane={i}, m={m}, n={n}, k={k}, edge={edge:?}, suffix={suffix}"
                );
                seen += 1;
                if stop == Some(seen) {
                    Break(())
                } else {
                    Continue(())
                }
            };
            let flow = match edge {
                None => batch.endpoints_at_most(target, k, visit),
                Some(e) if suffix => batch.overhang_suffix_at_most(target, k, e, visit),
                Some(e) => batch.overhang_prefix_at_most(target, k, e, visit),
            };
            if stop != Some(seen) {
                assert_eq!(flow, Ok(Continue(())));
                break;
            }
            assert_eq!(flow, Ok(Break(())));
        }
        for (i, row) in expected.iter_mut().enumerate() {
            assert_eq!(
                row.next(),
                None,
                "lane={i}, m={m}, n={n}, k={k}, edge={edge:?}, suffix={suffix}"
            );
        }
    };
    check(false);
    if edge.is_some() {
        check(true);
    }
}
