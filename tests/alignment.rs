mod common;
#[path = "common/one_edit.rs"]
mod one_edit;

use common::*;
use one_edit::ExpectedEdit;
use rust_edlib::aligner::{
    AlignConfig, Alignment, AlignmentMode, AlignmentTask, CigarFormat, EditOperation, EqualityPair,
    align,
};
use rust_edlib::{distance_at_most, distance_with_hint};

fn exercise(query: &[u8], target: &[u8], pairs: &[EqualityPair]) {
    for mode in MODES {
        let expected = quadratic(query, target, mode, pairs);
        let bounds = limits(expected.distance);
        check_tasks(query, target, mode, pairs, &expected, &bounds);
    }
}

#[test]
fn anchored_tight_budget_keeps_the_last_viable_word() {
    // A paid overhang followed by a long matching island. Gap, carry
    // and final partial-word rounding matter in both orientations.
    for n in [191, 192, 193, 319, 320, 321] {
        let mut q: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
        for shift in [63, 64, 65] {
            let mut t = vec![255; shift];
            t.extend_from_slice(&q[..n - 5]);
            for mode in [AlignmentMode::Prefix, AlignmentMode::Suffix] {
                let d = quadratic(&q, &t, mode, &[]).distance;
                for bound in [None, Some(d - 1), Some(d), Some(d + 1)] {
                    assert_eq!(
                        rust_edlib::score(&q, &t, mode, bound, &[]).unwrap(),
                        bound.is_none_or(|k| d <= k).then_some(d)
                    );
                }
                q.reverse();
                t.reverse();
            }
        }
    }
}

fn check_tasks(
    query: &[u8],
    target: &[u8],
    mode: AlignmentMode,
    pairs: &[EqualityPair],
    expected: &Expected,
    bounds: &[Option<usize>],
) {
    for &limit in bounds {
        let d = expected.distance;
        let wanted = limit.is_none_or(|k| d <= k).then_some(d);
        let score = rust_edlib::score(query, target, mode, limit, pairs).unwrap();
        let location = rust_edlib::locate(query, target, mode, limit, pairs).unwrap();
        assert_eq!(score, wanted, "{mode:?} limit={limit:?} pairs={pairs:?}");
        assert_eq!(location.as_ref().map(|hit| hit.score), wanted);
        if mode == AlignmentMode::Infix {
            let runs = rust_edlib::align_runs(query, target, mode, limit, pairs).unwrap();
            assert_eq!(runs.as_ref().map(|hit| hit.score), wanted);
            if let Some(hit) = runs {
                assert_eq!(hit.target, expected.first_infix_span(query.len()));
                replay_runs(query, target, pairs, &hit);
            }
            if pairs.is_empty() {
                assert_eq!(
                    location.map(|hit| hit.target),
                    check_literal(query, target, mode, limit, expected)
                );
                continue;
            }
        }
        let Some(hit) = location else { continue };
        match mode {
            AlignmentMode::Prefix if pairs.is_empty() => {
                assert_eq!(hit.target.start, 0);
                let span = &target[hit.target];
                assert_eq!(
                    quadratic(query, span, AlignmentMode::Global, pairs).distance,
                    d
                );
            }
            _ => {
                let index = if mode == AlignmentMode::Prefix {
                    expected.ends.len() - 1
                } else {
                    0
                };
                let end = (expected.ends[index] + 1) as usize;
                assert_eq!(hit.target, expected.starts[index]..end);
            }
        }
    }

    for task in TASKS {
        for &max_distance in bounds {
            let config = AlignConfig {
                mode,
                task,
                max_distance,
                additional_equalities: pairs,
            };
            let result = align(query, target, &config).unwrap_or_else(|error| {
                panic!("seed={SEED:#x} {config:?} query={query:?} target={target:?}: {error}")
            });
            assert_snapshot(
                query,
                target,
                &config,
                expected,
                &Snapshot::capture(&result),
            );
        }
    }
}

#[test]
fn exhaustive_binary_inputs_all_modes_tasks_and_distance_bounds() {
    let sequences = binary_strings(4);
    for query in &sequences {
        for target in &sequences {
            exercise(query, target, &[]);
        }
    }
}

#[test]
fn one_edit_infix_can_be_improved_by_an_overlapping_exact_match() {
    check_infix(b"ACGT", b"ACGT", &[]);
    check_infix(b"ACGT", b"ACGACGT", &[]);
    check_infix(b"ACGT", b"ACGACGTACGT", &[]);
    check_infix(b"A", b"xxAA", &[]);
    check_infix(b"A", b"xx", &[]);

    // T ~ N ~ G does not make ACGG exact. The first improvement is
    // ACGN, not the later literal ACGT.
    let pairs = [EqualityPair::new(b'T', b'N'), EqualityPair::new(b'N', b'G')];
    check_infix(b"ACGT", b"ACGGACGNACGT", &pairs);

    for m in [2, 63, 64, 65, 128, 129] {
        let mut query = vec![b'A'; m];
        query[m - 1] = b'C';
        let prepared = rust_edlib::InfixQuery::new(&query).unwrap();
        let mut target = vec![b'A'; m + 3];
        for d in [1, 0] {
            check_infix(&query, &target, &[]);
            assert_eq!(prepared.distance(&target), Ok(d));
            assert_eq!(
                rust_edlib::infix_distance_at_most(&query, &target, 1),
                Ok(Some(d))
            );
            target.push(b'C');
        }
    }
}

#[test]
fn infix_indel_incumbents_keep_their_span_until_an_exact_improvement() {
    for m in [63, 64, 65, 127, 128, 129] {
        let query: Vec<_> = (0..m as u8).collect();
        for extra in [false, true] {
            let mut target = query.clone();
            if extra {
                target.insert(m / 2, 255);
            } else {
                target.remove(m / 2);
            }
            // A unique internal gap, then a tied occurrence and finally an
            // exact improvement at the last possible end.
            target.push(254);
            target.extend_from_within(..);
            check_infix(&query, &target, &[]);
            target.extend_from_slice(&query);
            check_infix(&query, &target, &[]);
        }
    }
}

#[test]
fn exact_infix_keeps_the_first_overlap_after_repeated_near_misses() {
    use rust_edlib::{InfixQuery, Location, infix_distance_at_most, infix_locate_at_most};

    for len in [7, 8, 9, 15, 16, 17, 18, 63, 64, 65] {
        let mut unit = vec![b'A'; len];
        unit[len / 2] = 0;
        let repeated = unit.repeat(4);
        // A single marker can overlap only on the flanking As. Repeated
        // markers allow a much shorter shift, retaining three full units.
        for (query, shift) in [(&unit[..], len / 2 + 1), (&repeated[..], len)] {
            let prepared = InfixQuery::new(query).unwrap();
            let m = query.len();
            let mut target = vec![b'A'; 2 * m];
            target.extend_from_slice(query);
            target[2 * m + len / 2 - 1] = 255; // Wrong left half, matching right half.

            // First a one-edit miss, then one exact hit, then two tied hits.
            for hits in 0..=2 {
                if hits != 0 {
                    target.extend_from_slice(&query[m - shift..]);
                }
                check_infix(query, &target, &[]);
                let first = target.windows(m).position(|window| window == query);
                let exact = first.map(|_| 0);
                assert_eq!(infix_distance_at_most(query, &target, 0), Ok(exact));
                assert_eq!(prepared.distance_at_most(&target, 0), Ok(exact));
                assert_eq!(prepared.distance(&target), Ok(exact.unwrap_or(1)));
                assert_eq!(
                    infix_locate_at_most(query, &target, 0),
                    Ok(first.map(|i| Location {
                        score: 0,
                        target: i..i + m,
                    }))
                );
            }
        }
    }
}

#[test]
fn exact_infix_tracks_shifting_mismatches_between_identical_flanks() {
    use rust_edlib::{Location, infix_locate_at_most};

    for marker in [b'A', b'B'] {
        let mut query = [b'A'; 65];
        query[40] = marker;
        // Successive windows fail at different interior offsets. A match
        // may overlap the last false candidate or start after it.
        let mut t = vec![b'A'; 130];
        t[24] = 0;
        t[89] = 0;
        // Shifting interior mismatches exhaust the comparison budget
        // even when starting from the first one-edit end.
        check_infix(&query, &t, &[]);
        assert_eq!(infix_locate_at_most(&query, &t, 0), Ok(None));
        t.extend(query);
        check_infix(&query, &t, &[]);
        let start = if marker == b'A' { 90 } else { 130 };
        assert_eq!(
            infix_locate_at_most(&query, &t, 0),
            Ok(Some(Location {
                score: 0,
                target: start..start + query.len(),
            }))
        );
    }
}

#[test]
fn one_byte_infix_keeps_all_direct_matches_across_runs() {
    let pairs = [EqualityPair::new(b'A', b'B'), EqualityPair::new(b'B', b'C')];
    exercise(b"A", b"CCBAAACBBCA", &pairs);
    exercise(b"A", b"CCCC", &pairs);
}

#[cfg(edlib_counters)]
#[test]
fn one_byte_scoring_counts_membership_scans_separately_from_exact_windows() {
    use rust_edlib::{InfixQuery, counters, infix_distance, infix_distance_at_most};

    let query = b"A";
    let prepared = InfixQuery::new(query).unwrap();
    let miss = [b'x'; 2_048];
    counters::reset();
    assert_eq!(infix_distance(query, &miss), Ok(1));
    assert_eq!(counters::snapshot().exact_verify_bytes, miss.len() as u64);

    counters::reset();
    assert_eq!(prepared.distance_at_most(b"xAxx", 1), Ok(Some(0)));
    let work = counters::snapshot();
    assert_eq!((work.exact_windows, work.exact_verify_bytes), (0, 4));

    counters::reset();
    assert_eq!(infix_distance_at_most(query, b"xAxx", 0), Ok(Some(0)));
    let work = counters::snapshot();
    assert_eq!((work.exact_windows, work.exact_verify_bytes), (2, 0));
}

#[test]
fn score_only_distances_match_scalar_dp() {
    use rust_edlib::{
        distance, distance_at_most, infix_distance, infix_distance_at_most, prefix_distance,
        prefix_distance_at_most, suffix_distance, suffix_distance_at_most,
    };
    let check = |q: &[u8], t: &[u8]| {
        let global = quadratic(q, t, AlignmentMode::Global, &[]).distance;
        assert_eq!(distance(q, t), Ok(global));
        assert_eq!(distance(t, q), Ok(global));
        for k in limits(global).into_iter().flatten() {
            let expected = Ok((global <= k).then_some(global));
            assert_eq!(distance_at_most(q, t, k), expected);
            assert_eq!(distance_at_most(t, q, k), expected);
        }
        let prefix = quadratic(q, t, AlignmentMode::Prefix, &[]).distance;
        let suffix = quadratic(q, t, AlignmentMode::Suffix, &[]).distance;
        let infix = quadratic(q, t, AlignmentMode::Infix, &[]).distance;
        assert_eq!(prefix_distance(q, t), Ok(prefix));
        assert_eq!(suffix_distance(q, t), Ok(suffix));
        assert_eq!(infix_distance(q, t), Ok(infix));
        let scorers = [
            prefix_distance_at_most,
            suffix_distance_at_most,
            infix_distance_at_most,
        ];
        for (score, d) in scorers.into_iter().zip([prefix, suffix, infix]) {
            for k in limits(d).into_iter().flatten() {
                assert_eq!(score(q, t, k), Ok((d <= k).then_some(d)));
            }
        }
    };
    let words = binary_strings(5);
    for a in &words {
        for b in &words {
            check(a, b);
        }
    }
    check(b"ab", b"ax---ab"); // A cutoff hit before the exact match is not final.
    let mut late = vec![b'x'; 2049];
    late[..64].fill(b'a');
    late.extend([b'a'; 65]);
    check(&[b'a'; 65], &late); // Restart a multiword match after strong pruning.
    let mut rng = Rng::new(SEED);
    for n in BOUNDARY_LENGTHS {
        let query = rng.bytes(n);
        for m in [63, 64, 65, 129, n, 3 * n] {
            check(&query, &rng.bytes(m));
        }
        check(&query, &mutated(&mut rng, &query));
    }
    // An expensive pinned end and a cheap remainder give different retry
    // predictions in opposite directions. Neither can fix an endpoint.
    let query = rng.bytes(513);
    let mut target = query.clone();
    target[1..193].fill(255);
    target.splice(257..257, [0; 193]);
    target[0] ^= 1;
    *target.last_mut().unwrap() ^= 1;
    check(&query, &target);
    check(&target, &query);
}

fn framed(core: &[u8]) -> Vec<u8> {
    [&[0; 65][..], core, &[255; 63]].concat()
}

#[test]
fn configured_global_shortcuts_keep_the_original_target_span() {
    let check = |a: &[u8], b: &[u8], pairs: &[EqualityPair]| {
        let (a, b) = (framed(a), framed(b));
        for (query, target) in [(&a, &b), (&b, &a)] {
            let mode = AlignmentMode::Global;
            let expected = quadratic(query, target, mode, pairs);
            check_tasks(
                query,
                target,
                mode,
                pairs,
                &expected,
                &limits(expected.distance),
            );
        }
    };
    check(b"", b"_", &[]);
    check(b"A", b"__A_", &[]);
    check(b"ABC", b"_CAB_", &[]);
    let embedded = [&[b'_'; 513][..], &[b'A'; 129], b"_"].concat();
    check(&[b'A'; 129], &embedded, &[]);

    // A literal diagonal proof counts every byte. With direct equalities
    // only x costs an edit; A ~ a and a ~ x do not imply A ~ x.
    let mut target = [b'a'; 321];
    target[128] = b'x';
    check(&[b'A'; 321], &target, &[]);
    let pairs = [EqualityPair::new(b'A', b'a'), EqualityPair::new(b'a', b'x')];
    check(&[b'A'; 321], &target, &pairs);
}

#[test]
fn inclusive_and_vacuous_cutoffs_preserve_results_across_pinned_trims() {
    use rust_edlib::{
        align_runs, infix_distance_at_most, prefix_distance_at_most, suffix_distance_at_most,
    };

    let (head, tail) = ([b'P'; 65], [b'S'; 63]);
    let query = [&head[..], &[b'A'; 65], &tail].concat();
    let target = [&head[..], b"XXXXX", &[b'A'; 63], b"X", &tail].concat();
    let (m, n) = (query.len(), target.len());
    // Global may trim both ends, prefix and suffix only their pinned end.
    // Infix has no pinned end and the empty substring always costs m.
    for (mode, score, trimmed_upper, upper) in [
        (
            AlignmentMode::Global,
            distance_at_most as fn(&[u8], &[u8], usize) -> _,
            n - head.len() - tail.len(),
            n,
        ),
        (
            AlignmentMode::Prefix,
            prefix_distance_at_most,
            m - head.len(),
            m,
        ),
        (
            AlignmentMode::Suffix,
            suffix_distance_at_most,
            m - tail.len(),
            m,
        ),
        (AlignmentMode::Infix, infix_distance_at_most, m, m),
    ] {
        let expected = quadratic(&query, &target, mode, &[]);
        let d = expected.distance;
        let mut bounds = vec![
            None,
            Some(d - 1),
            Some(d),
            Some(trimmed_upper),
            Some(upper),
            Some(usize::MAX),
        ];
        bounds.dedup();
        check_tasks(&query, &target, mode, &[], &expected, &bounds);
        for k in bounds.into_iter().flatten() {
            let wanted = (k >= d).then_some(d);
            assert_eq!(score(&query, &target, k), Ok(wanted), "{mode:?}, k={k}");
            let runs = align_runs(&query, &target, mode, Some(k), &[]).unwrap();
            assert_eq!(
                runs.as_ref().map(|hit| hit.score),
                wanted,
                "{mode:?}, k={k}"
            );
            if let Some(hit) = runs {
                let ops = hit
                    .runs
                    .iter()
                    .flat_map(|r| std::iter::repeat_n(r.op as u8, r.len));
                replay(&query, &target, &[], hit.target, d, ops).unwrap();
            }
        }
    }
}

#[test]
fn single_anchored_locations_match_scalar_optima() {
    use rust_edlib::{prefix_locate, prefix_locate_at_most, suffix_locate, suffix_locate_at_most};

    let check = |query: &[u8], target: &[u8]| {
        for (mode, locate, bounded) in [
            (
                AlignmentMode::Prefix,
                prefix_locate as fn(&[u8], &[u8]) -> _,
                prefix_locate_at_most as fn(&[u8], &[u8], usize) -> _,
            ),
            (AlignmentMode::Suffix, suffix_locate, suffix_locate_at_most),
        ] {
            let expected = quadratic(query, target, mode, &[]);
            for bound in limits(expected.distance) {
                let hit = match bound {
                    None => Some(locate(query, target).unwrap()),
                    Some(k) => bounded(query, target, k).unwrap(),
                };
                let found = bound.is_none_or(|k| k >= expected.distance);
                assert_eq!(
                    hit.as_ref().map(|h| h.score),
                    found.then_some(expected.distance),
                    "{mode:?} {bound:?} query={query:?} target={target:?}"
                );
                let Some(hit) = hit else { continue };
                if mode == AlignmentMode::Suffix {
                    // Earliest start is the longest tied suffix.
                    assert_eq!(hit.target, expected.starts[0]..target.len());
                } else {
                    // Any optimal prefix is valid, including the empty prefix
                    // omitted from all-end reporting for whole-word queries.
                    assert_eq!(hit.target.start, 0);
                    let span = &target[hit.target];
                    assert_eq!(
                        quadratic(query, span, AlignmentMode::Global, &[]).distance,
                        hit.score
                    );
                }
            }
        }
    };
    let sequences = binary_strings(4);
    for query in &sequences {
        for target in &sequences {
            check(query, target);
        }
    }
    for len in [64, 65, 129] {
        check(&vec![b'A'; len], &vec![b'B'; len + 1]);
        // Dropping A, substituting X, or deleting X ties at lengths m-1, m, m+1.
        let tail = vec![b'B'; len - 1];
        check(
            &[&b"A"[..], &tail].concat(),
            &[&b"---AX"[..], &tail].concat(),
        );
    }
}

#[test]
fn anchored_locations_are_pinned_and_cutoffs_are_inclusive() {
    use rust_edlib::{
        Location, prefix_locate, prefix_locate_at_most, suffix_locate, suffix_locate_at_most,
    };
    for (locate, bounded, target, span) in [
        (
            prefix_locate as fn(&[u8], &[u8]) -> _,
            prefix_locate_at_most as fn(&[u8], &[u8], usize) -> _,
            b"AXC__",
            0..3,
        ),
        (suffix_locate, suffix_locate_at_most, b"__AXC", 2..5),
    ] {
        let hit = Location {
            score: 1,
            target: span,
        };
        assert_eq!(locate(b"ABC", target), Ok(hit.clone()));
        assert_eq!(bounded(b"ABC", target, usize::MAX), Ok(Some(hit.clone())));
        assert_eq!(bounded(b"ABC", target, 1), Ok(Some(hit)));
        assert_eq!(bounded(b"ABC", target, 0), Ok(None));
        assert_eq!(bounded(b"ABC", b"_ABC_", 0), Ok(None));
        assert_eq!(bounded(b"ABC", b"", 2), Ok(None));
        assert_eq!(
            bounded(b"ABC", b"", 3),
            Ok(Some(Location {
                score: 3,
                target: 0..0
            }))
        );
    }

    let query = [0, 255];
    let left = [0, 255, 128];
    let right = [128, 0, 255];
    let prefix = Location {
        score: 0,
        target: 0..2,
    };
    let suffix = Location {
        score: 0,
        target: 1..3,
    };
    assert_eq!(
        prefix_locate_at_most(&query, &left, 0),
        Ok(Some(prefix.clone()))
    );
    assert_eq!(
        suffix_locate_at_most(&query, &right, 0),
        Ok(Some(suffix.clone()))
    );
    // The absolute length gap isn't a lower bound when the target is longer.
    assert_eq!(prefix_locate_at_most(&query, &left, 1), Ok(Some(prefix)));
    assert_eq!(suffix_locate_at_most(&query, &right, 1), Ok(Some(suffix)));
    assert_eq!(prefix_locate_at_most(&query, &right, 0), Ok(None));
    assert_eq!(suffix_locate_at_most(&query, &left, 0), Ok(None));
    assert_eq!(
        prefix_locate_at_most(b"", &left, 0),
        Ok(Some(Location {
            score: 0,
            target: 0..0
        }))
    );
    assert_eq!(
        suffix_locate_at_most(b"", &right, 0),
        Ok(Some(Location {
            score: 0,
            target: 3..3
        }))
    );
}

#[test]
fn anchored_locations_handle_ties_without_collecting_them() {
    use rust_edlib::{Location, prefix_locate, suffix_locate};

    let prefix = prefix_locate(b"ABC", b"ABXC").unwrap();
    assert_eq!(prefix.score, 1);
    assert_eq!(prefix.target.start, 0);
    assert!((2..=4).contains(&prefix.target.end)); // AB, ABX and ABXC all cost one.
    assert_eq!(
        suffix_locate(b"ABC", b"AXBC"),
        Ok(Location {
            score: 1,
            target: 0..4
        })
    );
}

#[test]
fn semiglobal_exact_query_gap_requires_a_subsequence() {
    use rust_edlib::{
        Location, align_runs, infix_distance_at_most, infix_locate_at_most,
        prefix_distance_at_most, prefix_locate_at_most, suffix_distance_at_most,
        suffix_locate_at_most,
    };
    let query = b"AXBXC";
    let gap = 2;
    let pairs = [EqualityPair::new(b'C', b'D'), EqualityPair::new(b'D', b'E')];
    let cases = [
        (
            AlignmentMode::Prefix,
            prefix_distance_at_most as fn(&[u8], &[u8], usize) -> _,
            prefix_locate_at_most as fn(&[u8], &[u8], usize) -> _,
        ),
        (
            AlignmentMode::Infix,
            infix_distance_at_most,
            infix_locate_at_most,
        ),
        (
            AlignmentMode::Suffix,
            suffix_distance_at_most,
            suffix_locate_at_most,
        ),
    ];
    for (mode, distance, locate) in cases {
        let target = b"ABC";
        assert_eq!(distance(query, target, gap - 1), Ok(None));
        assert_eq!(locate(query, target, gap - 1), Ok(None));
        assert_eq!(
            align_runs(query, target, mode, Some(gap - 1), &[]),
            Ok(None)
        );
        assert_eq!(distance(query, target, gap), Ok(Some(gap)));
        assert_eq!(
            locate(query, target, gap),
            Ok(Some(Location {
                score: gap,
                target: 0..3
            }))
        );
        let hit = align_runs(query, target, mode, Some(gap), &[])
            .unwrap()
            .unwrap();
        assert_eq!((hit.score, hit.target.clone()), (gap, 0..3));
        assert_eq!(hit.cigar(CigarFormat::Extended).to_string(), "1=1I1=1I1=");

        let target = b"ABD";
        assert_eq!(distance(query, target, gap), Ok(None));
        assert_eq!(locate(query, target, gap), Ok(None));
        assert_eq!(align_runs(query, target, mode, Some(gap), &[]), Ok(None));
        assert_eq!(distance(query, target, gap + 1), Ok(Some(gap + 1)));
        assert_eq!(
            locate(query, target, gap + 1).unwrap().unwrap().score,
            gap + 1
        );
        assert_eq!(
            align_runs(query, target, mode, Some(gap + 1), &[])
                .unwrap()
                .unwrap()
                .score,
            gap + 1
        );
        let hit = align_runs(query, target, mode, Some(gap), &pairs)
            .unwrap()
            .unwrap();
        assert_eq!((hit.score, hit.target), (gap, 0..3));
        assert_eq!(align_runs(query, b"ABE", mode, Some(gap), &pairs), Ok(None));

        for (target, pairs) in [
            (b"ABC", &[][..]),
            (b"ABD", &[][..]),
            (b"ABD", &pairs[..]),
            (b"ABE", &pairs[..]),
        ] {
            let expected = quadratic(query, target, mode, pairs);
            check_tasks(
                query,
                target,
                mode,
                pairs,
                &expected,
                &[Some(gap), Some(gap + 1)],
            );
        }
    }
}

#[test]
fn semiglobal_widening_above_a_large_gap_recovers_the_full_span() {
    use rust_edlib::{
        Location, align_runs, infix_distance_at_most, infix_locate_at_most,
        prefix_distance_at_most, prefix_locate_at_most, suffix_distance_at_most,
        suffix_locate_at_most,
    };

    // Only the full target retains every A. The middle costs another 129
    // edits above the length gap, unless A and B are directly equal.
    let query = &[b'A'; 705];
    let target = [&[b'A'; 65][..], &[b'B'; 129], &[b'A'; 65]].concat();
    let pairs = [EqualityPair::new(b'B', b'A')];
    for (target, pairs, d) in [
        (&target[..], &[][..], query.len() - 130),
        (&target[..], &pairs[..], query.len() - target.len()),
        (&[][..], &[][..], query.len()),
    ] {
        let span = 0..target.len();
        let expected = Expected {
            distance: d,
            ends: vec![target.len() as isize - 1],
            starts: vec![0],
        };
        let bounds = [
            None,
            Some(d - 1),
            Some(d),
            Some(query.len()),
            Some(usize::MAX),
        ];
        for mode in [
            AlignmentMode::Prefix,
            AlignmentMode::Suffix,
            AlignmentMode::Infix,
        ] {
            check_tasks(query, target, mode, pairs, &expected, &bounds);
            for k in bounds {
                let hit = align_runs(query, target, mode, k, pairs).unwrap();
                let wanted = k.is_none_or(|k| k >= d).then_some(d);
                assert_eq!(hit.as_ref().map(|h| h.score), wanted);
                if let Some(hit) = hit {
                    assert_eq!(hit.target, span);
                    let ops = hit
                        .runs
                        .iter()
                        .flat_map(|r| std::iter::repeat_n(r.op as u8, r.len));
                    replay(query, target, pairs, hit.target, d, ops).unwrap();
                }
            }
        }
        if pairs.is_empty() {
            for k in [d - 1, d, usize::MAX] {
                for score in [
                    prefix_distance_at_most,
                    suffix_distance_at_most,
                    infix_distance_at_most,
                ] {
                    assert_eq!(score(query, target, k), Ok((k >= d).then_some(d)));
                }
                for locate in [
                    prefix_locate_at_most,
                    suffix_locate_at_most,
                    infix_locate_at_most,
                ] {
                    let hit = Location {
                        score: d,
                        target: span.clone(),
                    };
                    assert_eq!(locate(query, target, k), Ok((k >= d).then_some(hit)));
                }
            }
        }
    }
}

#[test]
fn infix_endpoints_keep_the_cutoff_after_exact_hits_and_reset_after_break() {
    use std::ops::ControlFlow::{Break, Continue};

    for n in [0, 1, 63, 64, 65, 127, 128, 129, 257] {
        let q = vec![b'a'; n];
        let mut prepared = rust_edlib::InfixQuery::new(&q).unwrap();
        let text = [&q[..], b"b", &q].concat();
        for k in [usize::MAX, 0, 1, n, 2] {
            let mut seen = Vec::new();
            let stopped = prepared.endpoints_at_most(&text, k, |end, score| {
                seen.push((end, score));
                if score == 0 { Break(()) } else { Continue(()) }
            });
            assert_eq!(stopped, Ok(Break(())));
            let mut expected: Vec<_> = (n.saturating_sub(k)..=n).map(|i| (i, n - i)).collect();
            assert_eq!(seen, expected);

            // Before the second full run, every nonempty n-byte suffix
            // includes the mismatch. Dropping a byte costs at least as much.
            if k >= 1 {
                expected.extend((n + 1..=2 * n).map(|end| (end, 1)));
            }
            expected.push((text.len(), 0));
            seen.clear();
            let complete = prepared.endpoints_at_most(&text, k, |end, score| {
                seen.push((end, score));
                Continue(())
            });
            assert_eq!(complete, Ok(Continue(())));
            assert_eq!(seen, expected, "n={n}, k={k}");

            seen.clear();
            let empty = prepared.endpoints_at_most(b"", k, |end, score| {
                seen.push((end, score));
                Break(())
            });
            assert_eq!(empty, Ok(if n <= k { Break(()) } else { Continue(()) }));
            assert_eq!(seen, if n <= k { vec![(0, n)] } else { vec![] });
        }
    }
}

#[test]
fn prepared_infix_reuses_only_the_query_across_targets_and_cutoffs() {
    fn shareable<T: Send + Sync>() {}
    shareable::<rust_edlib::InfixQuery<'_>>();
    let mut rng = Rng::new(SEED);
    for m in [0, 1, 7, 8, 63, 64, 65, 127, 129, 257] {
        let q = rng.bytes(m);
        let prepared = rust_edlib::InfixQuery::new(&q).unwrap();
        let exact = [b"first".as_slice(), &q, b"last"].concat();
        let near = mutated(&mut rng, &q);
        let short = &q[..m / 2];
        let other = rng.bytes(m + 18);
        for t in [&exact[..], &other, short, &[], &near, &exact, short] {
            let d = quadratic(&q, t, AlignmentMode::Infix, &[]).distance;
            for k in [
                0,
                m.saturating_sub(t.len()),
                d.saturating_sub(1),
                d,
                usize::MAX,
            ] {
                assert_eq!(prepared.distance_at_most(t, k), Ok((d <= k).then_some(d)));
            }
            assert_eq!(prepared.distance(t), Ok(d));
        }
    }
}

#[test]
fn prepared_infix_direct_equalities_match_scalar_scores_at_every_end() {
    use std::ops::ControlFlow::Continue;

    let pairs = [EqualityPair::new(b'A', b'B'), EqualityPair::new(b'B', b'C')];
    let check = |query: &[u8], targets: &[&[u8]]| {
        let mut prepared = {
            let temporary = pairs;
            rust_edlib::InfixQuery::with_equalities(query, &temporary).unwrap()
        };
        for &target in targets {
            let scores: Vec<_> = (0..=target.len())
                .map(|end| quadratic(query, &target[..end], AlignmentMode::Suffix, &pairs).distance)
                .collect();
            let d = *scores.iter().min().unwrap();
            assert_eq!(prepared.distance(target), Ok(d));
            for k in (0..=query.len()).chain([usize::MAX]) {
                assert_eq!(
                    prepared.distance_at_most(target, k),
                    Ok((d <= k).then_some(d))
                );
                let mut seen = Vec::new();
                let flow = prepared.endpoints_at_most(target, k, |end, score| {
                    seen.push((end, score));
                    Continue(())
                });
                assert_eq!(flow, Ok(Continue(())));
                let expected = scores.iter().copied().enumerate().filter(|&(_, s)| s <= k);
                assert!(
                    seen.into_iter().eq(expected),
                    "query={query:?} target={target:?} k={k}"
                );
            }
        }
    };
    check(b"", &[b"", b"ABC"]);
    check(b"A", &[b"C", b"B", b"", b"ABC"]);
    check(b"BA", &[b"CCB", b"AC", b"B", b"CA"]);
    // One edit at end 128, then overlapping exact matches through both
    // directions of the pairs. The short target requires a gap-only match.
    let mut query = [b'A'; 129];
    query[64] = b'C';
    check(&query, &[&[b'B'; 132], &[b'B'; 128], b""]);
}

#[test]
fn unbounded_infix_recovers_an_early_optimum_after_a_narrow_band_miss() {
    use rust_edlib::{infix_distance, infix_distance_at_most};

    let query = [b'a'; 257];
    let mut target = vec![b'a'; 160];
    target.extend([b'x'; 257]);
    target.extend([b'a'; 145]);
    // The first run costs 97 deletions, the last costs 112. A wider pass
    // must reconsider the first run, not resume at the end of the target.
    check_infix(&query, &target, &[]);
    assert_eq!(infix_distance(&query, &target), Ok(97));
    assert_eq!(
        infix_distance_at_most(&query, &target, usize::MAX),
        Ok(Some(97))
    );
    assert_eq!(infix_distance_at_most(&query, &target, 96), Ok(None));

    let disjoint = [b'x'; 300];
    assert_eq!(infix_distance(&query, &disjoint), Ok(query.len()));
    assert_eq!(
        infix_distance_at_most(&query, &disjoint, query.len() - 1),
        Ok(None)
    );
}

#[cfg(target_pointer_width = "32")]
#[test]
fn infix_large_query_sizes_profile_by_used_rows() {
    let query = vec![b'x'; 64 << 20];
    assert_eq!(
        rust_edlib::infix_distance(&query, b"x"),
        Ok(query.len() - 1)
    );
}

#[cfg(target_pointer_width = "32")]
#[test]
fn global_equalities_do_not_require_an_unaddressable_mask_table() {
    // The shorter side needs 257 rows, exceeding isize::MAX bytes. The
    // longer, uniform side needs just two. Neither input is too long.
    let n = 64 << 20;
    let query = vec![b'A'; n + 1];
    let mut target = vec![b'A'; n];
    for (byte, value) in target.iter_mut().zip(0..=255) {
        *byte = value;
    }
    let config = AlignConfig {
        max_distance: Some(1),
        additional_equalities: &[EqualityPair::new(b'B', b'C')],
        ..Default::default()
    };
    assert_eq!(
        align(&query, &target, &config).unwrap().edit_distance(),
        None
    );
    assert_eq!(
        align(&target, &target, &config).unwrap().edit_distance(),
        Some(0)
    );
}

#[test]
fn infix_batch_preparation_skips_independent_shortcuts() {
    use rust_edlib::InfixQuery;

    let q = b"ACGT";
    let pairs = [EqualityPair::new(b'T', b'N')];
    // No masks for literal exact, one-byte, empty or gap-only searches.
    for (query, k) in [(&q[..], 0), (&b"A"[..], 1), (&b""[..], 1)] {
        assert!(
            InfixQuery::for_batch(query, [4, 5], k, &[])
                .unwrap()
                .is_none()
        );
    }
    for extra in [&[][..], &pairs] {
        // Only one target uses query masks; a single search is enough.
        assert!(
            InfixQuery::for_batch(q, [0, 1, 3, 4], 1, extra)
                .unwrap()
                .is_none()
        );
    }
    // The literal exact shortcut is not valid with extra equalities.
    let prepared = InfixQuery::for_batch(q, [4, 5], 0, &pairs)
        .unwrap()
        .unwrap();
    assert_eq!(prepared.distance_at_most(b"ACGN", 0), Ok(Some(0)));
    assert_eq!(prepared.distance_at_most(b"ACGAA", 0), Ok(None));
}

#[test]
fn infix_distance_task_reports_every_tied_end() {
    let target = vec![b'a'; 1_000_000];
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Distance,
        ..Default::default()
    };
    let result = align(b"a", &target, &config).unwrap();
    assert_eq!(result.edit_distance(), Some(0));
    assert!(result.end_offsets().eq(1..=target.len()));
    assert_eq!(result.end_offset(target.len() - 1), Some(target.len()));
    assert_eq!(result.end_offset(usize::MAX), None);
}

fn check_infix(query: &[u8], target: &[u8], pairs: &[EqualityPair]) {
    let mode = AlignmentMode::Infix;
    let expected = quadratic(query, target, mode, pairs);
    let bounds = limits(expected.distance);
    check_tasks(query, target, mode, pairs, &expected, &bounds);
}

#[test]
fn extra_equalities_keep_single_location_and_traceback_ties_distinct() {
    use rust_edlib::{AlignmentMode::*, align_runs, locate};

    let pairs = [EqualityPair::new(b'A', b'N'), EqualityPair::new(b'N', b'C')];
    for m in [63, 64, 65, 127, 128, 129] {
        // A and C do not match. The empty span and every length up to m tie.
        let q = vec![b'A'; m];
        let t = vec![b'C'; m + 1];
        for (mode, span) in [(Prefix, 0..m), (Infix, 0..usize::from(m % 64 == 0))] {
            let hit = locate(&q, &t, mode, None, &pairs).unwrap().unwrap();
            assert_eq!((hit.score, hit.target), (m, span));
            let runs = align_runs(&q, &t, mode, None, &pairs).unwrap().unwrap();
            assert_eq!((runs.score, runs.target), (m, 0..0));
        }
    }
}

#[test]
fn infix_exact_and_disjoint_ties_cross_whole_words() {
    let pairs = [EqualityPair::new(b'A', b'a'), EqualityPair::new(b'a', b'x')];
    // Every offset from m on ends an overlapping exact hit under A ~ a.
    check_infix(&[b'A'; 129], &[b'a'; 1_153], &pairs);
    // A !~ x: d=m, including ends beyond m where the earliest start moves.
    // Only the whole-word queries omit the initial empty boundary.
    for m in [64, 65, 128, 129] {
        let query = vec![b'A'; m];
        check_infix(&query, &[b'x'; 263], &[]);
        check_infix(&query, &[b'x'; 263], &pairs);
    }
}

#[test]
fn exhaustive_infix_starts_across_overlapping_windows() {
    // Include targets long enough for multiple full m+d windows. Compare
    // every ordered pair, not just the first placement used for traceback.
    let targets = binary_strings(8);
    for query in binary_strings(4) {
        for target in &targets {
            let config = AlignConfig {
                mode: AlignmentMode::Infix,
                task: AlignmentTask::Locations,
                ..Default::default()
            };
            let expected = quadratic(&query, target, config.mode, &[]);
            // A prefix ending at the first one-edit hit exposes the
            // incumbent even when the full search replaces it with an exact hit.
            if expected.distance == 0 && !query.is_empty() {
                let end = endpoint_scores(&query, target, &[], 0.0, Some(0))
                    .into_iter()
                    .position(|d| d == 1)
                    .unwrap();
                let hit = rust_edlib::infix_locate(&query, &target[..end]).unwrap();
                assert_eq!((hit.score, hit.target.end), (1, end));
            }
            check_literal(&query, target, config.mode, Some(1), &expected);
            let result = align(&query, target, &config).unwrap();
            assert_snapshot(
                &query,
                target,
                &config,
                &expected,
                &Snapshot::capture(&result),
            );
        }
    }
    // Adjacent ends can share a start or change span length: 0, 0, 1, 1.
    check_infix(b"AC", b"AAGC", &[]);
}

#[test]
fn infix_ties_enter_and_leave_shifted_windows() {
    for m in [
        7, 8, 15, 16, 31, 32, 63, 64, 65, 127, 128, 129, 255, 256, 257,
    ] {
        let mut query = vec![b'A'; m];
        query[m / 2] = b'C';
        // One end, two ends, first full source, first reusable window.
        for n in m - 1..=m + 2 {
            check_infix(&query, &vec![b'A'; n], &[]);
        }
        let mut t = vec![b'A'; 3 * m];
        t.extend([0, 255]);
        t.extend(vec![b'A'; m + 3]);
        t.extend_from_within(..);
        check_infix(&query, &t, &[]);
    }

    // A trailing edit leaves two winning phases per period. Interrupt
    // a run, change the period, then return to the original phase.
    let mut query = b"ACG".repeat(43);
    query.push(b'X');
    let mut t = b"ACG".repeat(420);
    t[419] = 0;
    t.extend(b"ACGT".repeat(51));
    t.extend(b"ACG".repeat(1300));
    check_infix(&query, &t, &[]);
}

#[test]
fn infix_ties_compare_actual_masks_and_extend_only_over_matches() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 1)];
    let mut t: Vec<_> = (0..1536).map(|i| if i % 7 < 3 { 0 } else { 255 }).collect();
    for i in [157, 285, 639, 1016] {
        t[i] = 1;
    }
    let mut query = [0; 129];
    // 0 and 255 have identical masks here, but 1 does not. Changing
    // the last query byte distinguishes 0 and 255 in the first reverse word.
    query[128] = 2;
    check_infix(&query, &t, &pairs);
    query[128] = 1;
    query[63] = 2;
    check_infix(&query, &t, &pairs);

    // Only bit zero of the partial final reverse word distinguishes 0
    // from 255. Ends 130 and 131 need starts 1 and 3, not a shift to 2.
    query[128] = 0;
    query[0] = 1;
    let mut t = [0; 131];
    t[1] = 255;
    t[3] = 255;
    check_infix(&query, &t, &pairs);

    // Repeatedly slide a uniform query over runs separated by unknown
    // symbols. Different lengths (including m+d) win at adjacent ends.
    let mut target = Vec::new();
    for n in [62, 60, 62, 59, 5, 61, 62, 60, 62] {
        target.extend(vec![255; n]);
        target.extend([1, 9, 1]);
    }
    check_infix(&[0; 65], &target, &pairs);
}

#[test]
fn infix_interrupted_aliases_bound_mask_work() {
    let pairs = [
        EqualityPair::new(b'A', b'a'),
        EqualityPair::new(b'A', b'N'),
        EqualityPair::new(b'C', b'N'),
    ];
    let mut query = [b'A'; 256];
    query[255] = b'C';
    let mut target = b"Aa".repeat(192);
    // N matches C too early for an exact hit. It moves through every
    // candidate window, defeating reuse after a long equivalent prefix.
    target[254] = b'N';
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Locations,
        max_distance: Some(1),
        additional_equalities: &pairs,
    };
    let expected = quadratic(&query, &target, config.mode, &pairs);
    #[cfg(edlib_counters)]
    rust_edlib::counters::reset();
    let result = align(&query, &target, &config).unwrap();
    #[cfg(edlib_counters)]
    assert!(
        rust_edlib::counters::snapshot().start_mask_words
            <= (target.len() * query.len().div_ceil(64)) as u64
    );
    assert_snapshot(
        &query,
        &target,
        &config,
        &expected,
        &Snapshot::capture(&result),
    );
}

#[test]
fn infix_minimum_length_and_longest_reverse_ties_share_one_result() {
    let pairs = [EqualityPair::new(b'a', b'A'), EqualityPair::new(b'a', b'x')];
    let mut target = vec![b'a'; 64];
    for _ in 0..3 {
        target.push(b'x');
        target.extend([b'a'; 64]);
    }
    // d=1. The first end e=m-d forces start zero. Later runs end with
    // optimal spans of 64, 65 and 66 bytes; choose the earliest start for
    // each end, including when it is right at the reverse window boundary.
    check_infix(&[b'A'; 65], &target, &pairs);
    // A single last byte replaces every one of those provisional ties.
    target.push(b'a');
    check_infix(&[b'A'; 65], &target, &pairs);
}

#[test]
fn first_infix_path_uses_the_longest_tied_reverse_match() {
    let pairs = [EqualityPair::new(b'A', b'a'), EqualityPair::new(b'a', b'x')];
    let tail = [&[b'B'; 62][..], b"C"].concat();
    let query = [&b"AA"[..], &tail].concat();
    let target = [&[b'!'; 129][..], b"aaxx", &tail].concat();
    // Lengths 63 through 67 all cost two. Only a direct match to both
    // lowercase a's followed by two deletions spans the full 67 bytes.
    check_infix(&query, &target, &pairs);
}

#[test]
fn infix_late_improvement_replaces_the_entire_empty_score_plateau() {
    let mut target = vec![b'x'; 2_048];
    target.push(b'A');
    // All preceding ends cost m. The only surviving end costs m-1 and
    // has m tied starts, not just the start of the matching byte.
    check_infix(&[b'A'; 64], &target, &[]);
}

#[test]
fn score_only_anchored_block_pruning_tracks_the_last_real_row() {
    // Cross the 2048-column strong-pruning boundary and force multiple
    // adaptive bands. Every query A absent from the target needs an edit,
    // even if the target end is free. Substituting all B's attains the bound.
    for len in [4095, 4096, 4097] {
        let query = vec![b'A'; len];
        let mut target = query.clone();
        for b in target.iter_mut().step_by(23) {
            *b = b'B';
        }
        target[len - 1] = b'B';
        let differences = target.iter().filter(|&&b| b == b'B').count();
        assert_eq!(
            rust_edlib::prefix_distance(&query, &target),
            Ok(differences)
        );
        assert_eq!(
            rust_edlib::suffix_distance(&query, &target),
            Ok(differences)
        );
        for score in [
            rust_edlib::prefix_distance_at_most,
            rust_edlib::suffix_distance_at_most,
        ] {
            assert_eq!(score(&query, &target, differences - 1), Ok(None));
            assert_eq!(score(&query, &target, differences), Ok(Some(differences)));
        }
    }
}

fn ternary_strings(max_len: u32) -> Vec<Vec<u8>> {
    (0..=max_len)
        .flat_map(|len| {
            (0..3usize.pow(len)).map(move |mut digits| {
                (0..len)
                    .map(|_| {
                        let byte = (digits % 3) as u8;
                        digits /= 3;
                        byte
                    })
                    .collect()
            })
        })
        .collect()
}

#[test]
fn exhaustive_one_edit_paths_and_runs() {
    let binary = binary_strings(4);
    let ternary = ternary_strings(3);
    let extra = [EqualityPair::new(0, 1), EqualityPair::new(1, 2)];
    let bounds = limits(1);
    for (inputs, pairs) in [(&binary, &[][..]), (&ternary, &[]), (&ternary, &extra)] {
        for query in inputs {
            for target in inputs {
                for mode in MODES {
                    let expected = quadratic(query, target, mode, pairs);
                    if expected.distance != 1 {
                        continue;
                    }
                    // No full-word origin omission at these lengths. Both
                    // APIs use the first optimal end and its earliest start.
                    let span = expected.starts[0]..(expected.ends[0] + 1) as usize;
                    let (op, index) = leaf_edit(query, &target[span], pairs);
                    let edit = ExpectedEdit {
                        op,
                        unit_at: index,
                        leaf_at: index,
                    };
                    for &max_distance in &bounds {
                        let config = AlignConfig {
                            mode,
                            task: AlignmentTask::Path,
                            max_distance,
                            additional_equalities: pairs,
                        };
                        edit.check(query, target, &config, &expected);
                    }
                }
            }
        }
    }
}

#[test]
fn exhaustive_nontransitive_and_symmetric_equalities() {
    // 0~1 and 1~2 never imply 0~2, including after reversing a path.
    let pairs = [
        EqualityPair::new(0, 1),
        EqualityPair::new(1, 2),
        EqualityPair::new(1, 0),
        EqualityPair::new(255, 255),
    ];
    let sequences = ternary_strings(2);
    for query in &sequences {
        for target in &sequences {
            exercise(query, target, &pairs);
        }
    }
    assert_eq!(
        align(
            &[0],
            &[2],
            &AlignConfig {
                additional_equalities: &pairs,
                ..Default::default()
            }
        )
        .unwrap()
        .edit_distance(),
        Some(1)
    );
}

#[test]
fn partner_only_symbols_cross_mask_widths_without_chaining() {
    let query = [0; 129];
    let mut target = query;
    for (i, byte) in [
        (0, 1),
        (62, 2),
        (63, 3),
        (64, 63),
        (65, 64),
        (127, 128),
        (128, 255),
    ] {
        target[i] = byte;
    }
    let pairs = [
        EqualityPair::new(1, 0),
        EqualityPair::new(1, 2),
        EqualityPair::new(2, 3),
        EqualityPair::new(63, 64),
        EqualityPair::new(0, 128),
        EqualityPair::new(255, 0),
    ];
    exercise(&query, &target, &pairs[1..4]); // All pair members absent from the query.
    // Neither the chain 0~1~2~3 nor the disconnected pair 63~64 should
    // introduce matches to 2, 3, 63 or 64. Exercise both a uniform mask
    // and a mixed query whose direct partners move it past seven rows.
    let mut mixed = query;
    mixed[60..64].copy_from_slice(&[4, 5, 6, 7]);
    for count in [1, 2, 3, 5, 6] {
        exercise(&query, &target, &pairs[..count]);
        exercise(&mixed, &target, &pairs[..count]);
    }
}

#[test]
fn every_byte_and_equality_direction_is_representable() {
    let pairs: Vec<_> = (0..=255u8)
        .map(|byte| EqualityPair::new(byte, byte.wrapping_add(1)))
        .collect();
    for query in 0..=255u8 {
        for target in 0..=255u8 {
            let config = AlignConfig {
                additional_equalities: &pairs,
                ..Default::default()
            };
            let expected = usize::from(
                query != target
                    && query.wrapping_add(1) != target
                    && target.wrapping_add(1) != query,
            );
            assert_eq!(
                align(&[query], &[target], &config).unwrap().edit_distance(),
                Some(expected),
                "query={query} target={target}"
            );
        }
    }
    let ascending: Vec<u8> = (0..=255).collect();
    let descending: Vec<u8> = (0..=255).rev().collect();
    exercise(&ascending, &descending, &pairs);
    exercise(&ascending, &ascending, &[]);
}

#[test]
fn all_word_boundaries_and_target_boundaries_match_scalar_dp() {
    let mut rng = Rng::new(SEED);
    for query_len in BOUNDARY_LENGTHS {
        let query = rng.bytes(query_len);
        for target_len in BOUNDARY_LENGTHS {
            let target = rng.bytes(target_len);
            exercise(&query, &target, &[]);
        }
        exercise(&query, &mutated(&mut rng, &query), &[]);
        let mut embedded = vec![255, 0, 128];
        embedded.extend_from_slice(&query);
        embedded.extend([128, 0, 255]);
        exercise(&query, &embedded, &[]);
    }
}

#[test]
fn seeded_all_byte_inputs_with_changing_equalities_and_configs() {
    let mut rng = Rng::new(SEED ^ 0xa11b_17e5);
    let pairs = [
        EqualityPair::new(0, 255),
        EqualityPair::new(255, 128),
        EqualityPair::new(128, 17),
        EqualityPair::new(b'N', b'A'),
    ];
    for case in 0..192 {
        let query_len = (rng.next() % 321) as usize;
        let query = rng.bytes(query_len);
        let target = if case % 3 == 0 {
            mutated(&mut rng, &query)
        } else {
            let target_len = (rng.next() % 321) as usize;
            rng.bytes(target_len)
        };
        exercise(&query, &target, if case % 2 == 0 { &pairs } else { &[] });
    }
}

#[test]
fn exact_empty_prefix_locations_preserve_full_word_reporting_convention() {
    for len in [1, 63, 64, 65, 127, 128, 129] {
        let query = vec![b'A'; len];
        let target = vec![b'B'; 3];
        for mode in [AlignmentMode::Prefix, AlignmentMode::Infix] {
            for task in TASKS {
                let config = AlignConfig {
                    mode,
                    task,
                    ..Default::default()
                };
                let result = align(&query, &target, &config).unwrap();
                let first: isize = if len % 64 == 0 { 0 } else { -1 };
                let last = if mode == AlignmentMode::Prefix {
                    len.min(target.len())
                } else {
                    target.len()
                } as isize
                    - 1;
                assert_eq!(result.edit_distance(), Some(len));
                assert_eq!(
                    result.end_locations(),
                    &(first..=last).collect::<Vec<_>>(),
                    "len={len} {config:?}"
                );
                if task != AlignmentTask::Distance {
                    let starts: Vec<_> = (first..=last)
                        .map(|end| {
                            if mode == AlignmentMode::Infix {
                                ((end + 1) as usize).saturating_sub(len)
                            } else {
                                0
                            }
                        })
                        .collect();
                    assert_eq!(result.start_locations(), Some(starts.as_slice()));
                }
                assert_snapshot(
                    &query,
                    &target,
                    &config,
                    &quadratic(&query, &target, mode, &[]),
                    &Snapshot::capture(&result),
                );
            }
        }
    }
}

#[test]
fn empty_inputs_paths_and_every_empty_infix_boundary_are_distinct_from_no_match() {
    for query in [b"".as_slice(), b"AC"] {
        for target in [b"".as_slice(), b"AC"] {
            exercise(query, target, &[]);
        }
    }
    for mode in MODES {
        let config = AlignConfig {
            mode,
            task: AlignmentTask::Path,
            max_distance: Some(0),
            ..Default::default()
        };
        let result = align(b"", b"", &config).unwrap();
        assert_eq!(result.path(), Some([].as_slice()));
        assert_eq!(result.cigar(CigarFormat::Extended).unwrap().to_string(), "");
    }
    let result = align(
        b"",
        b"AC",
        &AlignConfig {
            mode: AlignmentMode::Infix,
            task: AlignmentTask::Path,
            max_distance: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.end_locations(), &[-1, 0, 1]);
    assert_eq!(result.start_locations(), Some([0, 1, 2].as_slice()));
    assert_eq!(
        result.locations().unwrap().collect::<Vec<_>>(),
        vec![0..0, 1..1, 2..2]
    );
}

#[test]
fn starts_choose_earliest_optimum_and_path_covers_only_first_span() {
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Path,
        ..Default::default()
    };
    let result = align(b"AC", b"TACGAC", &config).unwrap();
    assert_eq!(result.edit_distance(), Some(0));
    assert_eq!(result.start_locations(), Some([1, 4].as_slice()));
    assert_eq!(result.end_locations(), &[2, 5]);
    assert_eq!(
        result.locations().unwrap().collect::<Vec<_>>(),
        vec![1..3, 4..6]
    );
    assert_eq!(result.path(), Some([EditOperation::Match; 2].as_slice()));
    // At the first endpoint both inserting and mismatching can be optimal.
    // Earlier starts choose the longer span, not an arbitrary traceback start.
    exercise(b"AA", b"BA", &[]);
    exercise(b"ABC", b"XXABXXABCABC", &[]);
}

#[test]
fn suffix_uses_the_longest_tied_span_at_the_cutoff_after_a_long_free_flank() {
    let flank = 1 << 20;
    let mut target = vec![b'!'; flank];
    // BC, XBC and aXBC all cost one edit, but only the longest uses a target deletion.
    target.extend_from_slice(b"aXBC");
    let pairs = [EqualityPair::new(b'A', b'a')];
    for (query, distance, start) in [(b"ABC".as_slice(), 1, flank), (b"", 0, target.len())] {
        let expected = Expected {
            distance,
            ends: vec![target.len() as isize - 1],
            starts: vec![start],
        };
        for task in TASKS {
            for max_distance in limits(distance) {
                let config = AlignConfig {
                    mode: AlignmentMode::Suffix,
                    task,
                    max_distance,
                    additional_equalities: &pairs,
                };
                let result = align(query, &target, &config).unwrap();
                assert_snapshot(
                    query,
                    &target,
                    &config,
                    &expected,
                    &Snapshot::capture(&result),
                );
            }
        }
    }
}

#[test]
fn cigar_literals_preserve_orientation_and_merge_standard_diagonals() {
    for (query, target, extended, standard) in [
        (b"ACGT".as_slice(), b"AGGT".as_slice(), "1=1X2=", "4M"),
        (b"ACGT", b"AGT", "1=1I2=", "1M1I2M"),
        (b"AGT", b"ACGT", "1=1D2=", "1M1D2M"),
        (b"", b"AC", "2D", "2D"),
        (b"AC", b"", "2I", "2I"),
        (b"", b"", "", ""),
    ] {
        let result = align(
            query,
            target,
            &AlignConfig {
                task: AlignmentTask::Path,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            result.cigar(CigarFormat::Extended).unwrap().to_string(),
            extended
        );
        assert_eq!(
            result.cigar(CigarFormat::Standard).unwrap().to_string(),
            standard
        );
        let runs = rust_edlib::align_runs(query, target, AlignmentMode::Global, None, &[])
            .unwrap()
            .unwrap();
        assert_eq!(runs.cigar(CigarFormat::Extended).to_string(), extended);
        assert_eq!(runs.cigar(CigarFormat::Standard).to_string(), standard);
    }
    let pairs = [EqualityPair::new(255, 128)];
    let result = align(
        &[0, 255],
        &[0, 128],
        &AlignConfig {
            task: AlignmentTask::Path,
            additional_equalities: &pairs,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        result.cigar(CigarFormat::Extended).unwrap().to_string(),
        "2="
    );
}

#[test]
fn adaptive_distance_and_strong_band_transitions_have_closed_form_answers() {
    // Cross adaptive doublings and the strong reduction at target columns
    // 0/2048/4096, without running quadratic DP on every bound and task.
    for distance in [1, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257] {
        let (query, target, expected) = known_substitutions(4_097, distance);
        for mode in MODES {
            for task in TASKS {
                for limit in limits(distance) {
                    let config = AlignConfig {
                        mode,
                        task,
                        max_distance: limit,
                        ..Default::default()
                    };
                    let result = align(&query, &target, &config).unwrap();
                    assert_snapshot(
                        &query,
                        &target,
                        &config,
                        &expected,
                        &Snapshot::capture(&result),
                    );
                }
            }
        }
    }
    // Length imbalance forces first-block movement; free-end modes still find
    // the interior exact match across a strong-reduction boundary.
    let mut rng = Rng::new(SEED ^ 2048);
    let query = rng.bytes(129);
    let mut target = vec![254; 2_049];
    target.extend_from_slice(&query);
    target.extend([253; 67]);
    exercise(&query, &target, &[]);
}

// The longer input embeds the shorter one, so the length difference is both
// a lower bound and attainable. Replay each public path independently: the
// coalesced and unit APIs need not choose the same embedding on a tie.
fn check_global_embedding(query: &[u8], target: &[u8], limit: Option<usize>) {
    let gap = query.len().abs_diff(target.len());
    check_global_paths(query, target, &[], gap, limit);
}

fn check_global_paths(
    query: &[u8],
    target: &[u8],
    pairs: &[EqualityPair],
    score: usize,
    limit: Option<usize>,
) -> Alignment {
    let expected = limit.is_none_or(|k| score <= k).then_some(score);
    let config = AlignConfig {
        task: AlignmentTask::Path,
        max_distance: limit,
        additional_equalities: pairs,
        ..Default::default()
    };
    let unit = align(query, target, &config).unwrap();
    let runs = rust_edlib::align_runs(query, target, AlignmentMode::Global, limit, pairs).unwrap();
    assert_eq!(unit.edit_distance(), expected);
    assert_eq!(runs.as_ref().map(|hit| hit.score), expected);
    let Some(hit) = runs else {
        assert!(
            unit.path().is_none()
                && unit.start_locations().is_none()
                && unit.end_locations().is_empty()
        );
        return unit;
    };
    let span = 0..target.len();
    assert!(unit.locations().unwrap().eq([span.clone()]));
    assert_eq!(hit.target, span);
    if score == 0 && !query.is_empty() {
        assert_eq!(hit.runs.len(), 1);
    }
    replay(
        query,
        target,
        pairs,
        span.clone(),
        score,
        unit.path().unwrap().iter().map(|&op| op as u8),
    )
    .unwrap();
    assert!(hit.runs.windows(2).all(|w| w[0].op != w[1].op));
    replay(
        query,
        target,
        pairs,
        span,
        score,
        hit.runs.iter().flat_map(|run| {
            assert!(run.len > 0);
            std::iter::repeat_n(run.op as u8, run.len)
        }),
    )
    .unwrap();
    unit
}

fn check_global_band_edges(mut query: Vec<u8>, mut target: Vec<u8>) {
    let score = quadratic(&query, &target, AlignmentMode::Global, &[]).distance;
    let check = |query: &[u8], target: &[u8]| {
        assert_eq!(distance_at_most(query, target, score - 1), Ok(None));
        assert_eq!(distance_at_most(query, target, score), Ok(Some(score)));
        assert_eq!(distance_with_hint(query, target, 0), Ok(score));
        for (query, target) in [(query, target), (target, query)] {
            for limit in [Some(score - 1), Some(score), None] {
                check_global_paths(query, target, &[], score, limit);
            }
        }
    };
    check(&query, &target);
    // Reversing both inputs preserves the optimum but reverses which edits
    // must be accounted for early in the search.
    query.reverse();
    target.reverse();
    check(&query, &target);
}

#[test]
fn global_paths_across_partial_vector_groups() {
    for n in [
        63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 511, 512, 513, 1023, 1024, 1025,
    ] {
        let q: Vec<_> = (0..n).map(|i| ((i * 71 + i / 97) % 253) as u8).collect();
        let mut t = q.clone();
        for byte in t.iter_mut().step_by(3) {
            *byte = 255;
        }
        t.insert(n / 2, 254);
        *t.last_mut().unwrap() = 255;
        let pairs = [EqualityPair::new(0, 254), EqualityPair::new(254, 255)];
        for equalities in [&[][..], &pairs[..]] {
            let d = quadratic(&q, &t, AlignmentMode::Global, equalities).distance;
            for k in [Some(d - 1), Some(d), None] {
                check_global_paths(&q, &t, equalities, d, k);
            }
            if equalities.is_empty() {
                for hint in [d / 4, d * 2] {
                    assert_eq!(distance_with_hint(&q, &t, hint), Ok(d));
                }
            }
        }
    }
}

#[test]
fn global_trace_crosses_a_carry_chain_interrupted_by_a_gap() {
    // Both flanks must be aligned despite the unknowns on the ends.
    // The extra 1024 unknowns force a long gap across a checkpoint.
    let mut state = 2u32.wrapping_mul(0x84c9_62b5);
    let t: Vec<_> = (0..4096)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 30) as u8
        })
        .collect();
    let mut q = [&t[..2048], &[255; 1024], &t[2048..]].concat();
    q[0] = 255;
    *q.last_mut().unwrap() = 255;
    for k in [Some(1025), Some(1026), None] {
        check_global_paths(&q, &t, &[], 1026, k);
        check_global_paths(&t, &q, &[], 1026, k);
    }
}

#[test]
fn global_band_edges_follow_alternating_indel_excursions() {
    let (a, b, c, d) = ([b'A'; 63], [b'B'; 97], [b'C'; 97], [b'D'; 131]);
    // Opposing gaps cross both sides of the main diagonal. The shared blocks
    // make it cheaper to realign than to substitute across the excursions.
    let query = [&[b'Q'; 33][..], &a, &b, &[b'Q'; 67], &c, &d, b"Q"].concat();
    let target = [&a[..], &[b'T'; 65], &b, &c, &[b'T'; 37], &d, b"T"].concat();
    check_global_band_edges(query, target);
}

#[test]
fn global_tight_miss_can_be_decided_at_either_end_of_a_shift() {
    // At gap + 1 there is room for just one substitution and no opposing
    // indel. Substituting the final X cannot also account for all 65 Ns.
    // Dropping X and skipping the Ns costs gap + 2. Reverse both inputs
    // to put the expensive flank last, after the long cheap overlap.
    let overlap = b"ACGT".repeat(128);
    let query = [&overlap[..], b"X"].concat();
    let target = [&[b'N'; 65][..], &overlap].concat();
    check_global_band_edges(query, target);
}

#[test]
fn global_band_edges_keep_row_zero_across_a_hostile_flank() {
    let (a, b, c) = ([b'A'; 127], [b'B'; 641], [b'C'; 899]);
    // The longer input's midpoint lies in its unmatched flank, before any
    // query byte can match. The distinct shared blocks separate this flank
    // from the opposing gap. The last mismatch keeps trimming from hiding
    // the long cheap suffix, or the cheap prefix when reversed.
    let query = [&a[..], &b, &[b'Q'; 67], &c, b"Q"].concat();
    let target = [&[b'T'; 2_049][..], &a, &b, &c, b"T"].concat();
    check_global_band_edges(query, target);
}

#[test]
fn fixed_prefix_inclusive_paths() {
    let query = vec![b'A'; 8192];
    let mut target = query.clone();
    target[..512].fill(b'B');
    for k in [None, Some(511), Some(512), Some(513)] {
        check_global_paths(&query, &target, &[], 512, k);
    }
}

#[test]
fn configured_zero_global_paths() {
    check_global_paths(
        &[b'A'; 8192],
        &[b'B'; 8192],
        &[EqualityPair::new(b'A', b'B')],
        0,
        None,
    );
}

#[test]
fn configured_positive_global_paths() {
    let query = vec![0; 8192];
    let mut target = vec![255; query.len()];
    for byte in target.iter_mut().step_by(16) {
        *byte = 128;
    }
    let pairs = [EqualityPair::new(0, 255)];
    for (q, t) in [(&query, &target), (&target, &query)] {
        for k in [None, Some(511), Some(512)] {
            check_global_paths(q, t, &pairs, 512, k);
        }
    }
}

#[test]
fn global_tied_indels_replay_at_inclusive_bounds() {
    for (m, n) in [(1_617, 1_618), (1_617, 2_049), (4_094, 4_097)] {
        let long = vec![b'A'; n];
        let short = &long[..m];
        let gap = n - m;
        for (q, t) in [(short, long.as_slice()), (long.as_slice(), short)] {
            for limit in [Some(gap - 1), Some(gap), Some(gap + 1), None] {
                check_global_embedding(q, t, limit);
            }
        }
    }
}

#[test]
fn repetitive_global_ties_distinguish_legacy_traceback_from_split_paths() {
    // Backward unit traceback takes the final deletion before a diagonal.
    // This legacy leaf choice is byte-exact; runs need only replay.
    let repeat = [b'A'; 66];
    for (m, cigar) in [(64, "64=1D"), (65, "65=1D")] {
        for k in [1, m + 1, usize::MAX] {
            let leaf = check_global_paths(&repeat[..m], &repeat[..=m], &[], 1, Some(k));
            assert_eq!(
                leaf.cigar(CigarFormat::Extended).unwrap().to_string(),
                cigar
            );
        }
    }

    // Either shift of the alternating core costs two edits. A cutoff can
    // cover the entire trimmed core without covering the original inputs.
    let core = b"ab".repeat(193);
    let (query, target) = (framed(&core), framed(&b"ba".repeat(193)));
    for k in [core.len(), query.len(), usize::MAX] {
        check_global_paths(&query, &target, &[], 2, Some(k));
    }

    let pairs = [EqualityPair::new(b'A', b'a')];
    for (m, byte, pairs, k) in [
        (2_048, b'A', &[][..], 1),
        (4_097, b'a', pairs.as_slice(), usize::MAX),
    ] {
        let query = vec![b'A'; m];
        let target = vec![byte; m + 1];
        // A thin trace can put the gap last; an ambiguous checkpoint can
        // put it earlier. Require deterministic unit choices within a policy,
        // not identical gap placement across policies or output formats.
        let first = check_global_paths(&query, &target, pairs, 1, Some(k));
        let config = AlignConfig {
            task: AlignmentTask::Path,
            max_distance: Some(k),
            additional_equalities: pairs,
            ..Default::default()
        };
        let second = align(&query, &target, &config).unwrap();
        assert_eq!(first.path(), second.path());
    }
}

#[test]
fn one_word_global_paths_recover_an_off_diagonal_custom_match() {
    let bases = b"ACGT".repeat(16);
    let query = &bases[..63];
    let pairs = [EqualityPair::new(b'A', b'a'), EqualityPair::new(b'a', b'X')];
    // The two long targets straddle the legacy one-word leaf limit on
    // 64-bit platforms. Replay either decomposition, including its flanks.
    for n in [127, 21_845, 21_846] {
        let gap = n - query.len();
        let start = gap / 2;
        let mut target = vec![b'N'; n];
        target[start..start + query.len()].copy_from_slice(query);
        target[start] = b'a';
        target[start + 32] = b'X';
        // Every N and the X cost an edit (A ~ a ~ X does not chain).
        // The literal diagonal exceeds this budget, but the shifted hit fits.
        for limit in [Some(gap), Some(gap + 1), None] {
            check_global_paths(query, &target, &pairs, gap + 1, limit);
        }
    }
}

#[test]
fn near_ceiling_traces_keep_restrictive_cutoffs_and_exact_scores() {
    let pairs = [EqualityPair::new(b'A', b'C')];
    for (m, n) in [(63, 1024), (64, 1024), (65, 1024), (127, 1024), (129, 129)] {
        let query = vec![b'A'; m];
        let mut target = vec![b'B'; n];
        for limit in [None, Some(n - 1), Some(n)] {
            check_global_paths(&query, &target, &[], n, limit);
        }
        // A single off-diagonal match saves one substitution on the
        // unequal lengths. Widening must still return the actual score.
        target[n / 2] = b'C';
        for limit in [None, Some(n - 2), Some(n - 1), Some(usize::MAX)] {
            check_global_paths(&query, &target, &pairs, n - 1, limit);
        }
    }
}

#[test]
fn global_paths_keep_a_midpoint_gap_and_late_edits_after_widening() {
    let mut query = b"ACGT".repeat(1_024);
    query.push(b'A');
    let mut target = [&query[..2_048], &[b'N'; 16], &query[2_048..]].concat();
    let end = target.len();
    target[0] = b'N';
    target[end - 1] = b'N';
    // Each N costs one edit. Skipping the middle run and substituting
    // both ends attains that bound, regardless of the permitted band.
    for k in [18, 1_024] {
        check_global_paths(&query, &target, &[], 18, Some(k));
    }

    // Narrow attempts can reach every split column before the expensive
    // suffix defeats them. A wider retry must recover the last real row.
    target[end - 193..].fill(b'N');
    for limit in [Some(209), None] {
        check_global_paths(&query, &target, &[], 210, limit);
    }
}

#[test]
fn sparse_custom_masks_cross_a_checkpoint_gap_in_both_directions() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    // First and last symbols generate carries through long runs of empty
    // words in the forward and reverse profiles. The gap crosses the split.
    let mut query = [0; 4_097];
    query[0] = 1;
    query[2_048] = 2;
    query[4_096] = 3;
    let gap = 769;
    let mut target = vec![255; query.len() + gap];
    target[0] = 1;
    target[2_048..2_048 + gap].fill(128);
    target[2_048 + gap] = 2;
    target[4_096 + gap] = 3;
    target[63..128].fill(128);

    // No query byte matches 128: 0 ~ 255 ~ 128 must not chain. Skipping the
    // middle run and substituting the other 65 markers attains this bound.
    let d = gap + 65;
    for (q, t) in [(&query[..], &target[..]), (&target[..], &query[..])] {
        check_global_paths(q, t, &pairs, d, Some(d - 1));
        check_global_paths(q, t, &pairs, d, Some(d));
    }
}

#[test]
fn global_trace_recovers_forced_gaps_across_split_columns() {
    // Only the B bytes can be skipped at optimum. The first gap straddles
    // column 1024. The larger case crosses both 2048 and 4096, even when
    // a thin band would have allowed the smaller trace to fit in one leaf.
    for (n, begin, gap) in [(2_049, 808, 432), (8_193, 1_920, 2_304)] {
        let short = vec![b'A'; n - gap];
        let mut long = vec![b'A'; n];
        long[begin..begin + gap].fill(b'B');
        for (q, t) in [(&short, &long), (&long, &short)] {
            check_global_embedding(q, t, Some(gap));
        }
    }
}

#[test]
fn exhausted_global_history_still_returns_the_inclusive_hit() {
    // The large mandatory gap keeps almost all 16,384 blocks active. Three
    // checkpoints cannot coexist in 1 MiB, but this score is attainable.
    let query = vec![b'A'; 1 << 20];
    let target = [b'A'; 64];
    check_global_embedding(&query, &target, Some(query.len() - target.len()));
}

#[test]
fn twenty_thousand_byte_paths_are_optimal_replayable_and_deterministic() {
    // A 1,177-wide edit band over 20k columns exceeds the trace-memory cutoff
    // and exercises Hirschberg without a 400-million-cell scalar oracle.
    let (query, target, expected) = known_substitutions(20_000, 1_177);
    for mode in MODES {
        let config = AlignConfig {
            mode,
            task: AlignmentTask::Path,
            ..Default::default()
        };
        let first = Snapshot::capture(&align(&query, &target, &config).unwrap());
        assert_snapshot(&query, &target, &config, &expected, &first);
        let second = Snapshot::capture(&align(&query, &target, &config).unwrap());
        assert_eq!(first, second, "mode={mode:?} seed={SEED:#x}");
        let miss = align(
            &query,
            &target,
            &AlignConfig {
                max_distance: Some(1_176),
                ..config
            },
        )
        .unwrap();
        assert_eq!(miss.edit_distance(), None);
        assert!(miss.path().is_none());
    }
}

#[test]
fn owned_results_are_send_sync_and_outlive_inputs_equalities_and_config() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Alignment>();
    send_sync::<EqualityPair>();
    send_sync::<AlignConfig<'static>>();
    let result = {
        let query = vec![0, 255, b'N'];
        let target = vec![0, 128, b'A'];
        let pairs = [EqualityPair::new(255, 128), EqualityPair::new(b'N', b'A')];
        let config = AlignConfig {
            task: AlignmentTask::Path,
            additional_equalities: &pairs,
            ..Default::default()
        };
        align(&query, &target, &config).unwrap()
    };
    let result = std::thread::spawn(move || {
        assert_eq!(result.edit_distance(), Some(0));
        result
    })
    .join()
    .unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(result.path(), Some([EditOperation::Match; 3].as_slice())));
        scope.spawn(|| {
            assert_eq!(
                result.cigar(CigarFormat::Extended).unwrap().to_string(),
                "3="
            )
        });
    });
}

#[test]
fn repeated_calls_with_reused_mutating_configs_do_not_retain_state() {
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    let mut config = AlignConfig::default();
    for iteration in 0..96 {
        config.mode = MODES[iteration % MODES.len()];
        config.task = TASKS[(iteration / 3) % TASKS.len()];
        config.max_distance = [Some(0), None, Some(usize::MAX), Some(1)][iteration % 4];
        config.additional_equalities = if iteration % 2 == 0 { &pairs } else { &[] };
        for (query, target) in [
            (b"".as_slice(), b"".as_slice()),
            (&[0, 128][..], &[255, 128][..]),
            (b"ABC", b"ZABCDABC"),
        ] {
            let expected = quadratic(query, target, config.mode, config.additional_equalities);
            let first = Snapshot::capture(&align(query, target, &config).unwrap());
            assert_snapshot(query, target, &config, &expected, &first);
            assert_eq!(
                first,
                Snapshot::capture(&align(query, target, &config).unwrap())
            );
        }
    }
}

#[test]
fn twenty_thousand_byte_hirschberg_paths_handle_both_indel_orientations() {
    let (query, target, expected) = known_insertions(20_000, 23);
    for (query, target, expected) in [
        (query.as_slice(), target.as_slice(), expected.clone()),
        (
            target.as_slice(),
            query.as_slice(),
            Expected {
                ends: vec![query.len() as isize - 1],
                ..expected
            },
        ),
    ] {
        for limit in [None, Some(expected.distance), Some(expected.distance - 1)] {
            let config = AlignConfig {
                task: AlignmentTask::Path,
                max_distance: limit,
                ..Default::default()
            };
            let result = Snapshot::capture(&align(query, target, &config).unwrap());
            assert_snapshot(query, target, &config, &expected, &result);
        }
    }
}
