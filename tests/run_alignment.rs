mod common;
#[path = "common/one_edit.rs"]
mod one_edit;

use common::{MODES, binary_strings, equal, limits, quadratic};
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentStats, AlignmentTask, EditOperation, EqualityPair,
    GlobalProbe, Run, RunAlignment, align, align_runs, infix_locate, infix_locate_at_most,
};

fn replay(query: &[u8], target: &[u8], pairs: &[EqualityPair], alignment: &RunAlignment) {
    let mut query = query;
    let mut target = &target[alignment.target.clone()];
    let mut score = 0;
    let mut previous = None;
    for &Run { op, len } in &alignment.runs {
        assert!(len > 0);
        assert_ne!(previous.replace(op), Some(op), "runs must be coalesced");
        match op {
            EditOperation::Match | EditOperation::Mismatch => {
                for (&a, &b) in query[..len].iter().zip(&target[..len]) {
                    assert_eq!(equal(a, b, pairs), op == EditOperation::Match);
                }
                query = &query[len..];
                target = &target[len..];
            }
            EditOperation::Insert => query = &query[len..],
            EditOperation::Delete => target = &target[len..],
        }
        if op != EditOperation::Match {
            score += len;
        }
    }
    assert!(query.is_empty() && target.is_empty());
    assert_eq!(alignment.score, score);
}

fn check(query: &[u8], target: &[u8], pairs: &[EqualityPair]) {
    for mode in MODES {
        let expected = quadratic(query, target, mode, pairs);
        for bound in limits(expected.distance) {
            let result = align_runs(query, target, mode, bound, pairs).unwrap();
            assert_eq!(
                result.as_ref().map(|hit| hit.score),
                bound
                    .is_none_or(|k| expected.distance <= k)
                    .then_some(expected.distance),
                "mode={mode:?}, bound={bound:?}, query={query:?}, target={target:?}"
            );
            if mode == AlignmentMode::Infix && pairs.is_empty() {
                let location = match bound {
                    Some(k) => infix_locate_at_most(query, target, k).unwrap(),
                    None => Some(infix_locate(query, target).unwrap()),
                };
                assert_eq!(
                    location.as_ref().map(|hit| (hit.score, &hit.target)),
                    result.as_ref().map(|hit| (hit.score, &hit.target))
                );
            }
            let Some(alignment) = result else { continue };
            match mode {
                AlignmentMode::Global => assert_eq!(alignment.target, 0..target.len()),
                AlignmentMode::Prefix => assert_eq!(alignment.target.start, 0),
                AlignmentMode::Infix => {
                    use rust_edlib::CigarFormat::{Extended, Standard};

                    assert_eq!(alignment.target, expected.first_infix_span(query.len()));
                    let path: Vec<_> = alignment
                        .runs
                        .iter()
                        .flat_map(|run| std::iter::repeat_n(run.op as u8, run.len))
                        .collect();
                    for format in [Standard, Extended] {
                        let cigar = alignment.cigar(format).to_string();
                        common::check_cigar(&cigar, &path, format == Extended).unwrap();
                    }
                }
                AlignmentMode::Suffix => {
                    assert_eq!(alignment.target, expected.starts[0]..target.len());
                }
            }
            replay(query, target, pairs, &alignment);
        }
    }
}

#[test]
fn one_optimal_path_for_all_modes_and_bounds() {
    let inputs = binary_strings(3);
    for query in &inputs {
        for target in &inputs {
            check(query, target, &[]);
        }
    }
    // Byte equalities are symmetric, but they do not chain across pairs.
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    for len in [1, 63, 64, 65, 127, 128, 129] {
        let query: Vec<_> = [0, 255, 0, 1].into_iter().cycle().take(len).collect();
        let mut target = vec![2, 2, 2];
        target.extend(query.iter().map(|&b| if b == 0 { 255 } else { b }));
        target[len / 2 + 3] = 128;
        target.extend([2, 2]);
        check(&query, &target, &pairs);
    }
}

#[test]
fn one_edit_ties_at_logical_trace_splits() {
    use EditOperation::{Delete, Insert};
    use common::{Expected, one_edit_split};
    use one_edit::ExpectedEdit;

    let extra = [EqualityPair::new(0, 1), EqualityPair::new(1, 2)];
    for edit in [Insert, Delete] {
        let split = one_edit_split(edit);
        // A deletion can cross at row h-1 or h (h = half the columns).
        // Row h-1 wins, leaving the last gap of the leftmost leaf. Doubling
        // the span puts that child itself on either side of the threshold.
        // An insertion instead crosses at h or h+1, keeping the gap on the right.
        for (n, deletion) in [
            (split - 1, split - 4),
            (split, split / 2 - 1),
            (2 * (split - 1), split - 2),
            (2 * split, split / 2 - 1),
        ] {
            let m = if edit == Insert { n + 1 } else { n - 1 };
            let last = m.max(n) - 3;
            for pairs in [&[][..], &extra] {
                // Distinct two-byte guards force the full core even in Infix.
                // In the custom case 0 and 2 both match 1 but not each other.
                let mut query = vec![0; m];
                let mut core = vec![u8::from(!pairs.is_empty()); n];
                if !pairs.is_empty() {
                    for byte in query.iter_mut().step_by(2) {
                        *byte = 2;
                    }
                }
                query[..2].copy_from_slice(b"AB");
                query[m - 2..].copy_from_slice(b"YZ");
                core[..2].copy_from_slice(b"AB");
                core[n - 2..].copy_from_slice(b"YZ");
                for mode in MODES {
                    use AlignmentMode::*;
                    // Leave literal insertion hits gap-only at k=1. For
                    // deletions free flanks must not affect the leaf cutoff.
                    let start = usize::from(edit == Delete && matches!(mode, Infix | Suffix));
                    let mut target = vec![255; start];
                    target.extend_from_slice(&core);
                    if edit == Delete && matches!(mode, Prefix | Infix) {
                        target.push(255);
                    }
                    let expected = Expected {
                        distance: 1,
                        starts: vec![start],
                        ends: vec![(start + n) as isize - 1],
                    };
                    // Global can save a thin first trace without splitting.
                    // A restrictive, nearly full-width band forces the cuts;
                    // literal Global runs still trim the common prefix first.
                    let k = if mode == Global { m.max(n) - 1 } else { 1 };
                    for max_distance in [None, Some(k)] {
                        let config = AlignConfig {
                            mode,
                            task: AlignmentTask::Path,
                            max_distance,
                            additional_equalities: pairs,
                        };
                        let unit = if edit == Insert || (mode == Global && max_distance.is_none()) {
                            last
                        } else {
                            deletion
                        };
                        ExpectedEdit {
                            op: edit,
                            unit_at: unit,
                            leaf_at: last,
                        }
                        .check(&query, &target, &config, &expected);
                    }
                }
            }
        }
    }
}

#[test]
fn literal_trace_recovers_across_word_edges_and_retries() {
    // A gap of four gives absolute pass bounds 68 and 136. Every changed
    // or extra byte is absent from the other input, so each costs one edit.
    let target: Vec<_> = (0..911).map(|i| (i * 53 % 251) as u8).collect();
    for edits in [63, 64, 65, 131, 132, 133] {
        let mut query = target.clone();
        for i in 0..edits {
            query[i * 910 / (edits - 1)] = 255;
        }
        query.splice(63..63, [254; 4]);
        let d = edits + 4;
        for (a, b) in [(&query, &target), (&target, &query)] {
            for k in [None, Some(d - 1), Some(d), Some(d + 1)] {
                let answer = align_runs(a, b, AlignmentMode::Global, k, &[]).unwrap();
                assert_eq!(
                    answer.as_ref().map(|hit| hit.score),
                    k.is_none_or(|x| d <= x).then_some(d)
                );
                if let Some(hit) = answer {
                    assert_eq!(hit.target, 0..b.len());
                    replay(a, b, &[], &hit);
                }
            }
        }
    }
}

#[test]
fn bounded_literal_recovery_at_partial_and_straddled_checkpoints() {
    // Force mismatched ends and two gaps crossing word and checkpoint
    // boundaries. Compare to a separate quadratic score, not the tile pass.
    let mut seed = 0x8a72_0135u32;
    let q: Vec<_> = (0..2323)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let mut t = q.clone();
    t.drain(241..382);
    t.splice(1089..1089, (0..79).map(|i| i * 3));
    for byte in t.iter_mut().step_by(17) {
        *byte ^= 193;
    }
    *t.last_mut().unwrap() ^= 255;
    for (a, b) in [(&q, &t), (&t, &q)] {
        let d = quadratic(a, b, AlignmentMode::Global, &[]).distance;
        let probe = rust_edlib::GlobalProbe::new(a, b);
        for hint in [d - 1, d, d + 1] {
            for bound in [Some(d - 1), Some(d), Some(d + 1), Some(2 * d), None] {
                let hit = probe.resume_runs(bound, Some(hint)).unwrap();
                assert_eq!(
                    hit.as_ref().map(|h| h.score),
                    bound.is_none_or(|k| d <= k).then_some(d)
                );
                if let Some(hit) = hit {
                    assert_eq!(hit.target, 0..b.len());
                    replay(a, b, &[], &hit);
                }
            }
        }
    }
}

#[test]
fn literal_trace_recovers_tied_compact_bands() {
    // Every way to distribute four deletions among the 68 absent symbols
    // is optimal. Long matches cross pruning columns and both trimmed ends.
    let query = vec![b'A'; 8192];
    let mut target = query.clone();
    for i in 0..64 {
        target[1 + i * 8189 / 63] = 0;
    }
    target.splice(2049..2049, [255; 4]);
    for (a, b) in [(&query, &target), (&target, &query)] {
        let probe = GlobalProbe::new(a, b);
        assert_eq!(probe.align_runs(Some(67)), Ok(None));
        for k in [None, Some(68)] {
            let hit = probe.align_runs(k).unwrap().unwrap();
            assert_eq!(hit.score, 68);
            assert_eq!(hit.target, 0..b.len());
            replay(a, b, &[], &hit);
        }
    }
}

#[test]
fn global_one_edit_keeps_the_successful_pass_gap_placement() {
    use rust_edlib::CigarFormat::Extended;

    // Every gap position is optimal. An open search saves a compact trace;
    // a wide restrictive pass needs splits and selects the leftmost leaf.
    let query = [b'A'; 4095];
    let target = [b'N'; 4096];
    let pairs = [EqualityPair::new(b'A', b'N'), EqualityPair::new(b'N', b'C')];
    for (limit, expected) in [(None, "4095=1D"), (Some(4095), "1023=1D3072=")] {
        let config = AlignConfig {
            task: AlignmentTask::Path,
            max_distance: limit,
            additional_equalities: &pairs,
            ..Default::default()
        };
        let unit = align(&query, &target, &config).unwrap();
        assert_eq!(unit.cigar(Extended).unwrap().to_string(), expected);
        let runs = align_runs(&query, &target, AlignmentMode::Global, limit, &pairs)
            .unwrap()
            .unwrap();
        assert_eq!(runs.cigar(Extended).to_string(), expected);
    }
}

#[test]
fn checkpoint_children_preserve_split_gap_and_coalesce_matches() {
    // Every deletion position is optimal. The root sends the gap left;
    // the ambiguous quarter cut must still pick the end of the first leaf.
    let mut query = vec![b'A'; 4095];
    query[4094] = b'B';
    let target = vec![b'A'; 4096];
    let config = AlignConfig {
        mode: AlignmentMode::Global,
        task: AlignmentTask::Path,
        max_distance: Some(4095),
        additional_equalities: &[],
    };
    #[cfg(edlib_counters)]
    rust_edlib::counters::reset();
    let report = align(&query, &target, &config).unwrap();
    assert_eq!(report.edit_distance(), Some(2));
    assert_eq!(
        report
            .cigar(rust_edlib::CigarFormat::Extended)
            .unwrap()
            .to_string(),
        "1023=1D3071=1X"
    );
    #[cfg(edlib_counters)]
    {
        let work = rust_edlib::counters::snapshot();
        assert!(work.checkpoints > 0);
        assert_eq!(work.direct_tracebacks, 2);
        assert_eq!(work.splits, 0);
        assert_eq!(work.trace_bytes, 0);
    }

    // A nonliteral target exercises the same cuts in the coalesced API.
    let pairs = [EqualityPair::new(b'A', b'a')];
    let lower = vec![b'a'; target.len()];
    let hit = align_runs(&query, &lower, config.mode, config.max_distance, &pairs)
        .unwrap()
        .unwrap();
    assert_eq!(
        hit.cigar(rust_edlib::CigarFormat::Extended).to_string(),
        "1023=1D3071=1X"
    );
    replay(&query, &lower, &pairs, &hit);
}

#[test]
fn stats_count_the_same_path_in_units_and_runs() {
    let query = b"ABCxxDEFGHIJKLMyNOPQ";
    let target = b"..AB?DEFGHIzzJKLMNOXQ..";
    let pairs = [EqualityPair::new(b'C', b'?')];
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Path,
        additional_equalities: &pairs,
        ..Default::default()
    };
    let report = align(query, target, &config).unwrap();
    let runs = align_runs(query, target, config.mode, None, &pairs)
        .unwrap()
        .unwrap();
    // 3=2I6=2D4=1I2=1X1=; neither free target flank contributes columns.
    let stats = runs.stats();
    assert_eq!(report.stats(), Some(stats));
    assert_eq!(
        stats,
        AlignmentStats {
            matches: 16,
            mismatches: 1,
            insertions: 3,
            deletions: 2,
            insertion_runs: 2,
            deletion_runs: 1,
        }
    );
    assert_eq!(stats.edits(), 6);
    assert_eq!(stats.aligned_columns(), 22);
    assert_eq!(stats.gap_opens(), 3);
    assert_eq!(stats.identity(), Some(16.0 / 22.0));
    assert_eq!(stats.query_coverage(), Some(1.0));
    assert_eq!(stats.target_coverage(target.len()), Some(19.0 / 23.0));
}

#[test]
fn stats_distinguish_absent_empty_and_gap_only_paths() {
    let mut config = AlignConfig::default();
    for task in [AlignmentTask::Distance, AlignmentTask::Locations] {
        config.task = task;
        assert_eq!(align(b"", b"", &config).unwrap().stats(), None);
    }
    config.task = AlignmentTask::Path;
    let empty = align(b"", b"", &config).unwrap().stats().unwrap();
    assert_eq!(empty.aligned_columns(), 0);
    assert_eq!(empty.identity(), None);
    assert_eq!(empty.query_coverage(), None);
    assert_eq!(empty.target_coverage(0), None);

    let gap = align_runs(b"abc", b"", AlignmentMode::Global, None, &[])
        .unwrap()
        .unwrap()
        .stats();
    assert_eq!(gap.identity(), Some(0.0));
    assert_eq!(gap.query_coverage(), Some(1.0));
    assert_eq!(gap.target_coverage(0), None);

    config.max_distance = Some(0);
    assert_eq!(align(b"abc", b"", &config).unwrap().stats(), None);
}

#[test]
fn handles_empty_spans_and_tied_ends() {
    let query = [b'a'; 64];
    let target = b"bbbb";
    for mode in [AlignmentMode::Prefix, AlignmentMode::Infix] {
        assert_eq!(
            align_runs(&query, target, mode, Some(usize::MAX), &[]).unwrap(),
            Some(RunAlignment {
                score: query.len(),
                target: 0..0,
                runs: vec![Run {
                    op: EditOperation::Insert,
                    len: query.len()
                }],
            })
        );
    }
    let suffix = align_runs(&query, target, AlignmentMode::Suffix, None, &[])
        .unwrap()
        .unwrap();
    assert_eq!(suffix.target, 0..target.len()); // Longest of five tied suffixes.
    replay(&query, target, &[], &suffix);
    assert_eq!(
        align_runs(b"", target, AlignmentMode::Suffix, Some(0), &[]).unwrap(),
        Some(RunAlignment {
            score: 0,
            target: target.len()..target.len(),
            runs: vec![]
        })
    );

    let target = [b'a'; 4096];
    let hit = align_runs(&query, &target, AlignmentMode::Infix, None, &[])
        .unwrap()
        .unwrap();
    assert_eq!(
        hit,
        RunAlignment {
            score: 0,
            target: 0..query.len(),
            runs: vec![Run {
                op: EditOperation::Match,
                len: query.len()
            }],
        }
    );
}

#[test]
fn zero_cutoff_infix_finds_overlapping_binary_matches() {
    use rust_edlib::infix_distance_at_most;

    for len in [7, 8, 9, 25] {
        let query: Vec<_> = [0, 255]
            .into_iter()
            .cycle()
            .take(len - 1)
            .chain([128])
            .collect();
        for repeats in [1, 64] {
            let mut target = [0, 255].repeat(repeats);
            let start = target.len();
            // The unique hit overlaps failed candidates and ends at the last byte.
            target.extend_from_slice(&query);
            assert_eq!(infix_distance_at_most(&query, &target, 0), Ok(Some(0)));
            let hit = align_runs(&query, &target, AlignmentMode::Infix, Some(0), &[])
                .unwrap()
                .unwrap();
            assert_eq!((hit.score, &hit.target), (0, &(start..target.len())));
            assert_eq!(
                hit.runs,
                [Run {
                    op: EditOperation::Match,
                    len
                }]
            );

            *target.last_mut().unwrap() = 129;
            assert_eq!(infix_distance_at_most(&query, &target, 0), Ok(None));
            assert_eq!(
                align_runs(&query, &target, AlignmentMode::Infix, Some(0), &[]),
                Ok(None)
            );
            let pairs = [EqualityPair::new(128, 129)];
            assert_eq!(
                align_runs(&query, &target, AlignmentMode::Infix, Some(0), &pairs),
                Ok(Some(hit))
            );
        }
    }
}

#[test]
fn coalesces_a_run_across_checkpoint_and_traceback_leaves() {
    let query = vec![b'a'; 8192];
    let mut target = query.clone();
    target[0] = b'b';
    target[query.len() - 1] = b'b';
    let hit = align_runs(&query, &target, AlignmentMode::Global, Some(2), &[])
        .unwrap()
        .unwrap();
    assert_eq!(
        hit,
        RunAlignment {
            score: 2,
            target: 0..target.len(),
            runs: vec![
                Run {
                    op: EditOperation::Mismatch,
                    len: 1
                },
                Run {
                    op: EditOperation::Match,
                    len: query.len() - 2
                },
                Run {
                    op: EditOperation::Mismatch,
                    len: 1
                },
            ],
        }
    );
}

#[test]
fn long_gap_recovery_preserves_both_trimmed_ends_and_coalesces_runs() {
    // The gap starts one byte before a checkpoint in the trimmed core.
    // The larger gap can exhaust tile space after recovering the right flank.
    for gap in [513, 9973] {
        let mut short = vec![b'A'; 16_387];
        short[8192..].fill(b'B');
        let mut long = short.clone();
        long.splice(8192..8192, std::iter::repeat_n(128, gap));
        // Neither byte occurs in long: both cost an edit beyond the length gap.
        short[1] = 0;
        short[16_385] = 255;
        for (query, target) in [(&long, &short), (&short, &long)] {
            let hit = align_runs(query, target, AlignmentMode::Global, None, &[])
                .unwrap()
                .unwrap();
            assert_eq!(hit.score, gap + 2);
            assert_eq!(hit.target, 0..target.len());
            replay(query, target, &[], &hit);
            if query.len() > target.len() && gap == 9973 {
                // Recovery can restart after emitting the right flank backwards.
                // The replacement must contain the prefix and right flank once.
                assert_eq!(
                    hit.cigar(rust_edlib::CigarFormat::Extended).to_string(),
                    "1=1X8190=9973I8193=1X1="
                );
            }
        }
    }
}

#[test]
fn skewed_trimmed_runs_hit_the_gap_and_retry_a_failed_embedding() {
    let head = [0; 65];
    let tail = [255; 65];
    let query = [&head[..], b"ABC", &tail].concat();
    let middle = [b'_'; 33];
    let target = [&head[..], b"_A", &middle, b"BC_", &tail].concat();
    let miss = [&head[..], b"_A", &middle, b"BX_", &tail].concat();
    let gap = target.len() - query.len();
    for (query, target, miss_query, miss_target, indel) in [
        (&query, &target, &query, &miss, EditOperation::Delete),
        (&target, &query, &miss, &query, EditOperation::Insert),
    ] {
        for bound in [Some(gap), None] {
            let hit = align_runs(query, target, AlignmentMode::Global, bound, &[])
                .unwrap()
                .unwrap();
            assert_eq!((hit.score, hit.target.clone()), (gap, 0..target.len()));
            replay(query, target, &[], &hit);
            assert_eq!(
                hit.runs
                    .iter()
                    .filter(|r| r.op == indel)
                    .map(|r| r.len)
                    .sum::<usize>(),
                gap
            );
        }
        // Replacing C by X defeats the embedding in both directions.
        assert_eq!(
            align_runs(
                miss_query,
                miss_target,
                AlignmentMode::Global,
                Some(gap),
                &[]
            ),
            Ok(None)
        );
        for bound in [Some(gap + 1), None] {
            let hit = align_runs(miss_query, miss_target, AlignmentMode::Global, bound, &[])
                .unwrap()
                .unwrap();
            assert_eq!(hit.score, gap + 1);
            replay(miss_query, miss_target, &[], &hit);
        }
    }
}

#[test]
fn literal_shortcuts_preserve_legacy_ties_and_do_not_use_custom_equalities() {
    use EditOperation::{Delete, Match};

    let query = b"ba";
    let target = b"bbaa";
    for max_distance in [None, Some(2), Some(target.len()), Some(usize::MAX)] {
        let config = AlignConfig {
            task: AlignmentTask::Path,
            max_distance,
            ..Default::default()
        };
        let legacy = align(query, target, &config).unwrap();
        assert_eq!(legacy.path(), Some(&[Match, Delete, Match, Delete][..]));
        let hit = align_runs(query, target, AlignmentMode::Global, max_distance, &[])
            .unwrap()
            .unwrap();
        assert_eq!(hit.score, 2);
        replay(query, target, &[], &hit);
    }

    let query = [b'A'; 65];
    let target = [&[b'_'; 33][..], &[b'a'; 65], b"_"].concat();
    let gap = target.len() - query.len();
    let pairs = [EqualityPair::new(b'A', b'a')];
    for (query, target) in [(&query[..], &target[..]), (&target[..], &query[..])] {
        assert_eq!(
            align_runs(query, target, AlignmentMode::Global, Some(gap), &[]),
            Ok(None)
        );
        let hit = align_runs(query, target, AlignmentMode::Global, Some(gap), &pairs)
            .unwrap()
            .unwrap();
        assert_eq!(hit.score, gap);
        replay(query, target, &pairs, &hit);
    }
    let hit = align_runs(
        &[b'A'; 384],
        &[b'a'; 384],
        AlignmentMode::Global,
        Some(32),
        &pairs,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        hit.runs,
        [Run {
            op: Match,
            len: 384
        }]
    );
}

#[test]
fn one_byte_literal_runs_preserve_trim_and_inclusive_bounds() {
    use EditOperation::{Delete, Insert, Match, Mismatch};

    let short = b"P\xffS";
    for (long, diagonal, before, after, score) in [
        (b"P\x00\xff\x00\xff\x00S", Match, 1, 3, 4),
        (b"P\x00\x01\x00\x01\x00S", Mismatch, 0, 4, 5),
    ] {
        for (query, target, gap) in [
            (&short[..], &long[..], Delete),
            (&long[..], &short[..], Insert),
        ] {
            let mut runs = vec![Run { op: Match, len: 1 }];
            if before != 0 {
                runs.push(Run {
                    op: gap,
                    len: before,
                });
            }
            runs.extend([
                Run {
                    op: diagonal,
                    len: 1,
                },
                Run {
                    op: gap,
                    len: after,
                },
                Run { op: Match, len: 1 },
            ]);
            let expected = RunAlignment {
                score,
                target: 0..target.len(),
                runs,
            };
            let probe = GlobalProbe::new(query, target);
            for bound in limits(score) {
                let expected = bound.is_none_or(|k| score <= k).then_some(&expected);
                assert_eq!(
                    align_runs(query, target, AlignmentMode::Global, bound, &[])
                        .unwrap()
                        .as_ref(),
                    expected
                );
                assert_eq!(probe.align_runs(bound).unwrap().as_ref(), expected);
            }
        }
    }

    let probe = GlobalProbe::new(b"PxS", b"PyS");
    assert_eq!(probe.diagonal_score(), Some(1));
    assert_eq!(probe.align_runs(Some(0)), Ok(None));
    let hit = probe.align_runs(Some(1)).unwrap().unwrap();
    assert_eq!(
        hit.cigar(rust_edlib::CigarFormat::Extended).to_string(),
        "1=1X1="
    );
}

#[test]
fn one_byte_shared_trace_uses_direct_symmetric_equalities() {
    use EditOperation::{Delete, Insert, Match, Mismatch};

    let short = [255];
    let pairs = [
        EqualityPair::new(0, 255),
        EqualityPair::new(0, 128),
        EqualityPair::new(255, 127),
    ];
    for (long, before, diagonal) in [
        (&[128, 0, 255, 0, 128][..], 1, Match),
        (&[128, 255, 128][..], 1, Match),
        (&[128, 127, 128][..], 1, Match),
        (&[128; 5][..], 0, Mismatch),
        (&[0][..], 0, Match),
        (&[128][..], 0, Mismatch),
    ] {
        let score = long.len() - usize::from(diagonal == Match);
        for (query, target, gap) in [(&short[..], long, Delete), (long, &short[..], Insert)] {
            let after = long.len() - 1 - before;
            let runs: Vec<_> = [
                Run {
                    op: gap,
                    len: before,
                },
                Run {
                    op: diagonal,
                    len: 1,
                },
                Run {
                    op: gap,
                    len: after,
                },
            ]
            .into_iter()
            .filter(|run| run.len != 0)
            .collect();
            let unit: Vec<_> = runs
                .iter()
                .flat_map(|r| std::iter::repeat_n(r.op, r.len))
                .collect();
            let expected = RunAlignment {
                score,
                target: 0..target.len(),
                runs,
            };
            for bound in limits(score) {
                let found = bound.is_none_or(|k| score <= k);
                assert_eq!(
                    align_runs(query, target, AlignmentMode::Global, bound, &pairs)
                        .unwrap()
                        .as_ref(),
                    found.then_some(&expected)
                );
                let legacy = align(
                    query,
                    target,
                    &AlignConfig {
                        task: AlignmentTask::Path,
                        max_distance: bound,
                        additional_equalities: &pairs,
                        ..Default::default()
                    },
                )
                .unwrap();
                assert_eq!(legacy.edit_distance(), found.then_some(score));
                assert_eq!(legacy.path(), found.then_some(unit.as_slice()));
            }
        }
    }
}

#[test]
fn one_byte_trace_avoids_a_wide_profile_and_preserves_legacy_split_ties() {
    use EditOperation::{Delete, Insert, Match, Mismatch};

    let short = [255];
    let mut long: Vec<_> = (0..255u8).cycle().take(40_000).collect();
    let len = long.len();
    let gap = len - 1;
    assert_eq!(
        align_runs(&long, &short, AlignmentMode::Global, Some(gap), &[]),
        Ok(None)
    );
    assert_eq!(
        align_runs(&long, &short, AlignmentMode::Global, Some(len), &[]),
        Ok(Some(RunAlignment {
            score: len,
            target: 0..1,
            runs: vec![
                Run {
                    op: Mismatch,
                    len: 1
                },
                Run {
                    op: Insert,
                    len: gap
                }
            ],
        }))
    );

    let middle = len / 2; // One split; both halves fit the legacy trace budget.
    for (new_matches, chosen, diagonal) in [
        (&[][..], middle, Mismatch),
        (&[2][..], 2, Match),
        (&[middle + 3, middle + 7][..], middle + 3, Match),
    ] {
        for &i in new_matches {
            long[i] = short[0];
        }
        let score = len - usize::from(diagonal == Match);
        for max_distance in [None, Some(score)] {
            let config = AlignConfig {
                task: AlignmentTask::Path,
                max_distance,
                ..Default::default()
            };
            let result = align(&short, &long, &config).unwrap();
            assert_eq!(result.edit_distance(), Some(score));
            let path = result.path().unwrap();
            assert_eq!(path.len(), len);
            assert_eq!(path[chosen], diagonal);
            assert!(
                path[..chosen]
                    .iter()
                    .chain(&path[chosen + 1..])
                    .all(|&op| op == Delete)
            );
        }
    }
}

#[test]
fn cached_diagonal_or_myers_builds_one_full_span() {
    let query = [b'a'; 384];
    let mut target = query;
    target[20..40].fill(b'b');
    target[340..360].fill(b'b');
    let probe = GlobalProbe::new(&query, &target);
    assert_eq!(probe.diagonal_score(), Some(40));
    assert_eq!(probe.align_runs(Some(39)), Ok(None));
    let hit = probe.align_runs(None).unwrap().unwrap();
    assert_eq!(hit.target, 0..target.len());
    assert_eq!(hit.runs.len(), 5);
    replay(&query, &target, &[], &hit);
    assert_eq!(
        align_runs(&query, &target, AlignmentMode::Global, Some(40), &[]),
        Ok(Some(hit))
    );

    // Pin matching ends around a shifted, rather than substituted, core.
    let query = [&b"start"[..], &b"ab".repeat(192), b"end"].concat();
    let target = [&b"start"[..], &b"ba".repeat(192), b"end"].concat();
    let probe = GlobalProbe::new(&query, &target);
    assert_eq!(probe.diagonal_score(), None);
    assert_eq!(probe.align_runs(Some(1)), Ok(None));
    let hit = probe.align_runs(Some(2)).unwrap().unwrap();
    assert_eq!((hit.score, hit.target.clone()), (2, 0..target.len()));
    replay(&query, &target, &[], &hit);
}
