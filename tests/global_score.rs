mod common;

use common::quadratic;
use rust_edlib::{AlignmentMode, GlobalProbe, distance, distance_at_most, distance_with_hint};

fn scalar(a: &[u8], b: &[u8]) -> usize {
    quadratic(a, b, AlignmentMode::Global, &[]).distance
}

fn check(a: &[u8], b: &[u8], d: usize) {
    for (a, b) in [(a, b), (b, a)] {
        assert_eq!(distance(a, b), Ok(d));
        for hint in [0, d.saturating_sub(1), d, d + 1, usize::MAX] {
            assert_eq!(distance_with_hint(a, b, hint), Ok(d), "hint={hint}");
        }
        for k in [0, d.saturating_sub(1), d, d + 1, usize::MAX] {
            assert_eq!(
                distance_at_most(a, b, k),
                Ok((d <= k).then_some(d)),
                "k={k}"
            );
        }
    }
}

#[test]
fn short_optimum_can_cross_the_middle_at_either_query_edge() {
    for n in [2, 31, 32, 63, 64] {
        let query: Vec<_> = (0..n).map(|i| (199 * i) as u8).collect();
        for extra in [n + 2, n + 3] {
            let pad = vec![255; extra];
            for mut target in [[&pad[..], &query].concat(), [&query[..], &pad].concat()] {
                let pos = target.iter().position(|&b| b == query[n / 2]).unwrap();
                target[pos] = 254;
                check(&query, &target, scalar(&query, &target));
            }
        }
    }
}

#[test]
fn short_embeddings_can_finish_on_either_side_of_the_probe() {
    for m in [3usize, 16, 33, 64] {
        let mut query = vec![0; m];
        query[m - 1] = 1;
        let threshold = 256.max(8 * m);
        for n in [threshold - 1, threshold, threshold + 3] {
            let limit = (n / 4).max(6 * m);
            for end in [limit, limit + 1, n - 1] {
                let mut target = vec![255; n];
                // Both end bytes occur early, in the wrong order. The
                // final symbol must come from the end of the later copy.
                target[1] = query[m - 1];
                target[2] = query[0];
                target[end - m..end].copy_from_slice(&query);
                #[cfg(edlib_counters)]
                rust_edlib::counters::reset();
                assert_eq!(distance(&query, &target), Ok(n - m));
                #[cfg(edlib_counters)]
                assert_eq!(
                    rust_edlib::counters::snapshot().profiles == 0,
                    n >= threshold && end == limit
                );
                check(&query, &target, n - m);
                // A colliding byte passes the sample but cannot be matched.
                let mut changed = query.clone();
                changed[m - 2] = 64;
                check(&changed, &target, scalar(&changed, &target));
            }
        }
    }
}

#[test]
fn tight_cutoffs_reject_short_misses_but_accept_late_matches() {
    let query = [0xff; 64];
    let miss = [0; 64];
    for k in [0, 1, 3, 63] {
        assert_eq!(distance_at_most(&query, &miss, k), Ok(None));
    }
    let mut target = vec![0; 257];
    target.extend(query);
    check(&query, &target, 257);
    check(&query[..1], &target, target.len() - 1);
    check(&query[..1], &miss, miss.len());
    check(&[], &target, target.len());
}

#[test]
fn small_hints_handle_indel_excursions_at_both_edges() {
    let a: Vec<u8> = (0..265).map(|i| ((37 * i + i / 7) % 251) as u8).collect();
    for n in [65, 72, 127, 193, 265] {
        let a = &a[..n];
        for gap in [0, 1, 7, 28, 55, 56] {
            // These excursions use the extreme diagonals of the sliding window,
            // including a partially shifted last tile.
            let deleted = (56 - gap) / 2;
            let inserted = gap + deleted;
            for near_start in [false, true] {
                let mut b = a.to_vec();
                if near_start {
                    b.drain(1..1 + deleted);
                    b.splice(b.len() - 1..b.len() - 1, std::iter::repeat_n(255, inserted));
                } else {
                    b.drain(n - 1 - deleted..n - 1);
                    b.splice(1..1, std::iter::repeat_n(255, inserted));
                }
                check(a, &b, scalar(a, &b));
            }
        }
    }
}

#[test]
fn untrimmed_sliding_edges_distinguish_scores_55_56_and_57() {
    // More than one word survives trimming, with a partial final slide.
    // check() tries both orientations, including hints zero and d-1.
    let mut query: Vec<u8> = (0..137).collect();
    for gap in [55, 56] {
        let pad = vec![255; gap];
        let embedded = [&pad[1..], &query, &[255]].concat();
        check(&query, &embedded, gap);
        let mismatch = [&pad[..], &query[..136], &[255]].concat();
        check(&query, &mismatch, gap + 1);
    }

    // Distinct bytes force every match onto one diagonal. Reverse both
    // inputs to visit the opposite edge: +/-28 at gap zero, then 56 or -1
    // just outside the viable sliding band at gap 55 (score 57).
    for (inserted, deleted) in [(28, 28), (56, 1)] {
        let mut target = vec![255; inserted];
        target.extend_from_slice(&query[..query.len() - deleted]);
        check(&query, &target, inserted + deleted);
        query.reverse();
        target.reverse();
        check(&query, &target, inserted + deleted);
    }
}

#[test]
fn partial_last_slide_keeps_inclusive_hits_after_an_expensive_prefix() {
    let query = [b'A'; 2_053];
    for d in [8, 56, 57, 129] {
        // Every B needs one edit, including one insertion. The long matching
        // tail cannot rescue a prefix that has already exceeded the cutoff.
        let mut target = [b'A'; 2_054];
        target[..d - 1].fill(b'B');
        target[query.len()] = b'B'; // Prevent suffix trimming.
        for k in [7, 8, 55, 56] {
            assert_eq!(
                distance_at_most(&query, &target, k),
                Ok((k >= d).then_some(d))
            );
        }
        assert_eq!(distance_with_hint(&query, &target, 1), Ok(d));
    }
}

#[test]
fn loose_cutoffs_and_misleading_hints_still_require_an_exact_score() {
    let query = [b'A'; 4_097];
    let k = 1_024;
    for d in [2, k, k + 1] {
        // Both fringes look cheap regardless of the damage in the middle.
        let mut target = [b'A'; 4_098];
        target[0] = b'B';
        target[query.len()] = b'B';
        target[1_500..1_500 + d - 2].fill(b'B');
        for hint in [0, 1, 2, query.len() - 1, usize::MAX] {
            assert_eq!(distance_with_hint(&query, &target, hint), Ok(d));
        }
        let expected = Ok((k >= d).then_some(d));
        assert_eq!(distance_at_most(&query, &target, k), expected);
        assert_eq!(
            GlobalProbe::new(&query, &target).distance_at_most(k),
            expected
        );
    }
}

#[test]
fn dense_global_hint_keeps_a_tight_word_band() {
    // Each B costs one edit: 63 substitutions and one insertion. Neither
    // end trims, and the gap prevents a substitution-only shortcut.
    let query = [b'A'; 630];
    let mut target = [b'A'; 631];
    for b in target.iter_mut().step_by(10) {
        *b = b'B';
    }
    #[cfg(edlib_counters)]
    rust_edlib::counters::reset();
    assert_eq!(distance_with_hint(&query, &target, 64), Ok(64));
    #[cfg(all(edlib_counters, not(feature = "avx512")))]
    {
        // The portable band retains at most two words per column here.
        // Advancing a doomed edge on most columns exceeds that budget.
        let work = rust_edlib::counters::snapshot();
        assert!(work.words <= 2 * target.len() as u64, "{work:?}");
    }
    assert_eq!(distance_at_most(&query, &target, 63), Ok(None));
    assert_eq!(distance_at_most(&query, &target, 64), Ok(Some(64)));
}

#[test]
fn cheap_middle_does_not_hide_an_inclusive_hit_or_miss_at_the_ends() {
    let query = [b'A'; 1025];
    let k = 520;
    for d in [k, k + 1] {
        let mut target = [b'A'; 1026];
        // Each B requires an edit. One absorbs the mandatory gap, and
        // substitutions for the others attain d. The entire center agrees.
        target[..260].fill(b'B');
        target[1026 - (d - 260)..].fill(b'B');
        for (q, t) in [(&query[..], &target[..]), (&target[..], &query[..])] {
            let expected = Ok((d <= k).then_some(d));
            assert_eq!(distance_at_most(q, t, k), expected);
            assert_eq!(GlobalProbe::new(q, t).distance_at_most(k), expected);
            assert_eq!(distance_with_hint(q, t, k), Ok(d));
        }
    }
}

#[test]
fn skewed_global_scores_recover_from_early_and_late_embedding_failures() {
    let short = [b'A'; 513];
    let long = [&[0; 2_048][..], &short, &[255]].concat();
    let gap = long.len() - short.len();
    for missing in [None, Some(0), Some(short.len() - 1)] {
        let mut query = short;
        if let Some(i) = missing {
            query[i] = b'B';
        }
        let d = gap + usize::from(missing.is_some());
        check(&query, &long, d);
        let loose = gap + short.len() / 2;
        assert_eq!(distance_at_most(&query, &long, loose), Ok(Some(d)));
        let probe = GlobalProbe::new(&long, &query);
        assert_eq!(probe.distance_at_most(gap), Ok((d == gap).then_some(d)));
        assert_eq!(probe.distance_at_most(loose), Ok(Some(d)));
    }
}

#[test]
fn below_gap_estimates_handle_one_missing_match_and_severe_underestimates() {
    let short = [b'A'; 1025];
    let mut long = [b'N'; 4100];
    for chunk in long.chunks_exact_mut(4) {
        chunk[1] = b'A';
    }
    let gap = long.len() - short.len();
    for missing in [0, 1, 2, 257, short.len()] {
        // Every N costs an edit. Match the remaining As and substitute
        // for the missing ones to attain the lower bound.
        long[4 * (short.len() - missing)..].fill(b'N');
        let d = gap + missing;
        for (q, t) in [(&short[..], &long[..]), (&long[..], &short[..])] {
            for hint in [0, 1, gap - 1, gap, gap + 1] {
                assert_eq!(distance_with_hint(q, t, hint), Ok(d));
            }
            assert_eq!(distance_at_most(q, t, d - 1), Ok(None));
            assert_eq!(distance_at_most(q, t, d), Ok(Some(d)));
        }
    }
}

#[test]
fn long_sparse_scores_survive_clustered_edits_and_false_local_matches() {
    // Every N costs one edit. A run of Ns can swallow the entire length
    // difference, even when it is larger than the usual 64-edit slack.
    let query: Vec<_> = b"ACGT".iter().copied().cycle().take(16_385).collect();
    for gap in [1, 69] {
        for burst in [0, query.len() / 2, query.len()] {
            let mut target = query.clone();
            for b in target.iter_mut().step_by(32) {
                *b = b'N';
            }
            target.splice(burst..burst, std::iter::repeat_n(b'N', gap));
            let d = gap + query.len().div_ceil(32);
            check(&query, &target, d);
        }
    }

    // A local match inside the periodic stretch is not proof of an optimal
    // alignment. Deleting and reinserting one byte beats substitutions.
    let mut rotated = query.clone();
    rotated.rotate_left(1);
    check(&query, &rotated, 2);
}

#[test]
fn dense_ends_and_sparse_center_need_more_than_the_hint() {
    // Each B costs one edit. Absorb the gap in those edits, leaving the
    // long center untouched. Even the mandatory gap has zero extra slack.
    let query = [b'A'; 1_025];
    let target = [&[b'B'; 128][..], &[b'A'; 834], &[b'B'; 128]].concat();
    check(&query, &target, 256);
    for hint in [64, 65, 66] {
        assert_eq!(distance_with_hint(&query, &target, hint), Ok(256));
    }
}

#[test]
fn underestimated_hint_still_finds_the_exact_score() {
    let a: Vec<u8> = (0..265).map(|i| ((37 * i + i / 7) % 251) as u8).collect();
    // The optimum leaves the sliding window, which would overestimate the score.
    let mut b = [&a[..36], &[255; 48], &a[36..198], &a[246..]].concat();
    b[..32].fill(254);
    b[240..].fill(253);
    check(&a, &b, scalar(&a, &b));

    // The estimate is below the mandatory gap. The optimum still needs
    // four more edits than that gap, so the narrow attempt must widen.
    let target = [&[255; 129], &a[..261], &[254; 4]].concat();
    check(&a, &target, 133);
    check(&a, &a, 0);
}

#[test]
fn long_equal_flanks_stop_at_the_first_mismatch_in_either_direction() {
    let a: Vec<_> = (0..8193).map(|i| (i % 251) as u8).collect();
    for n in [31, 32, 33, 1023, 1024, 1025, 4095, 4096, 4097] {
        for pos in [n, a.len() - n - 1] {
            let mut b = a.clone();
            b[pos] = 255;
            check(&a, &b, 1);
            b.insert(pos, 254);
            check(&a, &b, 2);
        }
    }
}

#[test]
fn trimmed_global_scores_keep_the_ordered_gap_lower_bound() {
    let head = [0; 65];
    let tail = [255; 97];
    let query = [&head[..], b"ABC", &tail].concat();
    let target = [&head[..], b"_ABC_", &tail].concat();
    check(&query, &target, 2);
    // The multiset contains all query bytes but they are in the wrong order.
    let target = [&head[..], b"_CBA_", &tail].concat();
    assert_eq!(distance_at_most(&query, &target, 2), Ok(None));
    assert_eq!(distance_at_most(&target, &query, 2), Ok(None));
    check(&query, &target, scalar(&query, &target));
    check(&query, &query, 0);
    check(b"", b"ABC", 3);
}

#[test]
fn tight_prefix_certificates_distinguish_misses_from_late_conflicts() {
    for n in [255, 256, 257, 513] {
        let mut a = vec![0; n];
        let mut b = a.clone();
        for i in 0..32 {
            b[i * (n - 1) / 31] = 255;
        }
        for conflict in [false, true] {
            if conflict {
                // The last mismatch cancels a surplus. A disjoint prefix
                // can rule out 30, but not establish the cost of the rest.
                a[n - 1] = 255;
                b[n - 1] = 0;
            }
            let d = scalar(&a, &b);
            check(&a, &b, d);
            let probe = GlobalProbe::new(&a, &b);
            assert_eq!(probe.diagonal_score(), (!conflict).then_some(d));
            for k in [1, 30, 31, 32, 33] {
                let expected = Ok((d <= k).then_some(d));
                assert_eq!(distance_at_most(&a, &b, k), expected);
                assert_eq!(probe.distance_at_most(k), expected);
                assert_eq!(distance_with_hint(&a, &b, k), Ok(d));
            }
        }
    }
}

#[test]
fn equal_cost_gaps_can_extend_past_a_substitution_anchor() {
    for runs in [55, 56, 57, 64, 65, 130] {
        let a: Vec<_> = (0..runs).flat_map(|i| [i % 2; 20]).collect();
        for shift in [1, 2, 7, 8, 9] {
            let mut b = a.clone();
            b.rotate_left(shift);
            check(&a, &b, 2 * shift);
            assert_eq!(distance_at_most(&a, &b, 57), Ok(Some(2 * shift)));
        }
    }
}

#[test]
fn repeated_anchors_can_overprice_a_shift_even_in_a_tiny_band() {
    // A marker can be replaced and recreated every 64 bytes, but moving
    // the whole pattern beats that script. Never return the script itself.
    for blocks in [28, 29, 33, 65] {
        let mut a: Vec<_> = (0..blocks * 64).map(|i| (i % 4) as u8).collect();
        for marker in a.iter_mut().step_by(64) {
            *marker = 255;
        }
        let mut b = a.clone();
        b.rotate_left(12);
        let d = scalar(&a, &b);
        check(&a, &b, d);
        for k in [31, 32, 55, 56, 57, 111, 112, 113, 511, 512, 513, 1024] {
            assert_eq!(distance_at_most(&a, &b, k), Ok((d <= k).then_some(d)));
            assert_eq!(distance_with_hint(&a, &b, k), Ok(d));
        }
    }
}

#[test]
fn sparse_and_clustered_scripts_agree_with_scalar_across_lookahead_edges() {
    let mut rng = common::Rng::new(common::SEED);
    for n in [65, 128, 257, 512, 1023] {
        for burst in [7, 8, 9, 15, 16, 17] {
            let a = rng.bytes(n);
            let mut b = a.clone();
            b[0] ^= 1;
            b[n - 1] ^= 1;
            for _ in 0..n / 32 {
                b[rng.next() as usize % n] ^= 255;
            }
            b.splice(n / 2..n / 2, rng.bytes(burst));
            let d = scalar(&a, &b);
            check(&a, &b, d);
            for k in [55, 56, 57, 2 * d - 1, 2 * d, 2 * d + 1] {
                assert_eq!(distance_at_most(&a, &b, k), Ok((d <= k).then_some(d)));
            }
        }
    }
}

#[test]
fn failed_small_hints_and_loose_ceilings_keep_the_inclusive_optimum() {
    for n in [4095, 4096, 4097] {
        let a = vec![0; n];
        for d in [55, 56, 57, 63, 64, 65, 129] {
            // No ends trim. Every 255 costs one, including the insertion.
            let mut b = vec![0; n + 1];
            for i in 0..d {
                b[i * n / (d - 1)] = 255;
            }
            check(&a, &b, d);
            for k in [56, 57, 2 * d - 1, 2 * d, 2 * d + 1, 511, 512, 513] {
                assert_eq!(distance_at_most(&a, &b, k), Ok((d <= k).then_some(d)));
            }
        }
    }
}

#[test]
fn disjoint_mismatch_proof_gives_exact_scores_but_overlap_is_inconclusive() {
    let mut query = [b'x'; 384];
    query[128..192].fill(b'y');
    let mut target = query;
    target[40..64].fill(b'y');
    target[320..344].fill(b'y');
    let probe = GlobalProbe::new(&query, &target);
    assert_eq!(probe.diagonal_score(), Some(48));
    assert_eq!(probe.distance_at_most(47), Ok(None));
    assert_eq!(probe.distance_at_most(48), Ok(Some(48)));
    check(&query, &target, 48);

    let query: Vec<_> = b"ab".iter().copied().cycle().take(384).collect();
    let target: Vec<_> = b"ba".iter().copied().cycle().take(384).collect();
    let probe = GlobalProbe::new(&query, &target);
    assert_eq!(probe.diagonal_score(), None);
    assert_eq!(probe.distance_at_most(1), Ok(None));
    assert_eq!(probe.distance_at_most(2), Ok(Some(2)));
    assert_eq!(probe.distance_at_most(64), Ok(Some(2)));
    check(&query, &target, 2);
    assert_eq!(GlobalProbe::new(b"x", b"xx").diagonal_score(), None);
    assert_eq!(GlobalProbe::new(b"xx", b"xx").diagonal_score(), Some(0));
}

#[test]
fn a_failed_narrow_cone_cannot_turn_the_cutoff_into_a_witness() {
    // Every new 255 requires a paid edit. Substitutions plus the central
    // insertion attain 706. Rejecting through 704 cannot certify 705.
    let mut rng = common::Rng::new(common::SEED);
    let q = rng
        .bytes(4096)
        .into_iter()
        .map(|b| b % 251)
        .collect::<Vec<_>>();
    let mut t = q.clone();
    for j in 0..194 {
        t[4095 * j / 193] = 255;
    }
    t.splice(2048..2048, std::iter::repeat_n(255, 512));
    check(&q, &t, 706);
    for k in [519, 520, 521, 703, 704, 705, 706] {
        assert_eq!(distance_at_most(&q, &t, k), Ok((k >= 706).then_some(706)));
    }
}

#[test]
fn a_complete_probe_is_separate_from_a_myers_handoff() {
    let q: Vec<_> = (0..4097).map(|i| ((i * 17) % 251) as u8).collect();
    let mut t = q.clone();
    t.rotate_left(7);
    // A rotation has to pass through an off-center diagonal. The first
    // exact match needs at least seven gaps; returning costs seven more.
    let d = 14;
    #[cfg(edlib_counters)]
    rust_edlib::counters::reset();
    assert_eq!(distance_at_most(&q, &t, d), Ok(Some(d)));
    #[cfg(edlib_counters)]
    {
        let work = rust_edlib::counters::snapshot();
        assert_eq!(work.wave_hits, 1);
        assert_eq!(work.words, 0);
        assert_eq!(work.max_wave_width, d as u64 + 1);
        rust_edlib::counters::reset();
    }
    let probe = GlobalProbe::new(&q, &t);
    for k in [None, Some(d - 1), Some(d), Some(usize::MAX)] {
        let expected = Ok((k.is_none_or(|v| v >= d)).then_some(d));
        assert_eq!(probe.resume_distance(k, Some(0)), expected);
    }
    #[cfg(edlib_counters)]
    assert_eq!(rust_edlib::counters::snapshot().wave_attempts, 0);
}

#[test]
fn a_target_only_tail_can_cancel_a_mismatch_tag() {
    let q = [0; 1024];
    // A single target-only byte at either end suffices. Charging the
    // diagonal mismatch as well would return the incorrect score three.
    let t = [&[255][..], &q, &[255]].concat();
    check(&q, &t, 2);
    let mut t = t;
    t[1024] = 255;
    check(&q, &t, 3);
    assert_eq!(GlobalProbe::new(&q, &t).diagonal_score(), None);
    assert_eq!(GlobalProbe::new(&t, &q).diagonal_score(), None);
}

#[test]
fn skew_can_spend_one_substitution_before_the_first_missing_byte() {
    let q = [&[1, 2][..], &[3; 128]].concat();
    // Matching the first 1 greedily loses the earlier 2. A substitution
    // before the long matching run still achieves the one-extra bound.
    let mut t = [&[0, 2][..], &[3; 128], &[1; 256]].concat();
    let gap = t.len() - q.len();
    check(&q, &t, gap + 1);
    t[1] = 0;
    check(&q, &t, gap + 2);
    assert_eq!(distance_at_most(&q, &t, gap + 1), Ok(None));
}

#[test]
fn a_skipped_short_byte_costs_two_extra_edits_at_either_end() {
    // The initial 255 is absent. Replacing it would lose the only 254.
    // Skipping it lets all other bytes match, attaining gap + 2.
    let mut q = [&[255, 254][..], &[1; 127]].concat();
    let mut t = [&q[1..], &[0; 130]].concat();
    let gap = t.len() - q.len();
    for _ in 0..2 {
        assert_eq!(scalar(&q, &t), gap + 2);
        check(&q, &t, gap + 2);
        #[cfg(edlib_counters)]
        {
            rust_edlib::counters::reset();
            assert_eq!(distance_at_most(&q, &t, gap + 2), Ok(Some(gap + 2)));
            let counts = rust_edlib::counters::snapshot();
            assert_eq!(counts.extra_hits, 1);
            assert_eq!(counts.words, 0);
        }
        q.reverse();
        t.reverse();
    }
}

#[test]
fn the_first_finished_skew_frontier_can_be_more_expensive() {
    let q = [&[255][..], &[1; 127], &[254]].concat();
    // Two substitutions finish at the first 0 after the run. Waiting for
    // the final 254 avoids the second substitution. The 255 is absent.
    let mut t = [&[0][..], &[1; 127], &[0; 128], &[254, 0]].concat();
    let gap = t.len() - q.len();
    check(&q, &t, gap + 1);
    t[1] = 0;
    check(&q, &t, gap + 2);
    t[2] = 0;
    check(&q, &t, gap + 3);
    assert_eq!(distance_at_most(&q, &t, gap + 2), Ok(None));
}

#[test]
fn a_full_first_word_can_slide_by_one_row_at_the_cutoff() {
    // Matching target prefix [1,0,2] takes at least two edits from every
    // query row. Each following 255 needs a separate edit.
    let q: Vec<_> = (0..257).map(|i| (i % 251) as u8).collect();
    for d in 57..=64 {
        let mut t = q.clone();
        t.swap(0, 1);
        t[q.len() - d + 2..].fill(255);
        assert_eq!(scalar(&q, &t), d);
        for (a, b) in [(&q, &t), (&t, &q)] {
            for k in [d - 1, d, d + 1] {
                #[cfg(edlib_counters)]
                rust_edlib::counters::reset();
                assert_eq!(distance_at_most(a, b, k), Ok((d <= k).then_some(d)));
                #[cfg(edlib_counters)]
                if d <= k && k <= 63 {
                    let counts = rust_edlib::counters::snapshot();
                    assert_eq!(counts.words, q.len() as u64);
                    assert_eq!(counts.profiles, 1);
                }
            }
        }
    }
}

#[test]
fn a_probe_can_finish_a_displacement_without_another_wavefront() {
    let q: Vec<_> = (0..8192).map(|i| (i % 251) as u8).collect();
    let mut t = q.clone();
    t[0] = 255;
    t[8191] = 255;
    t.splice(4096..4096, [255; 512]);
    // Every 255 needs one edit and the displayed script costs 514.
    let d = 514;
    for (a, b) in [(&q, &t), (&t, &q)] {
        let probe = GlobalProbe::new(a, b);
        assert_eq!(probe.diagonal_score(), None);
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        // An unrestricted cutoff also exercises Core::distance.
        for k in [d - 1, d, d + 1, usize::MAX] {
            let expected = Ok((k >= d).then_some(d));
            assert_eq!(probe.distance_at_most(k), expected);
            assert_eq!(probe.resume_distance(Some(k), None), expected);
        }
        #[cfg(edlib_counters)]
        assert_eq!(rust_edlib::counters::snapshot().wave_attempts, 0);
    }
}

#[test]
fn displaced_script_limits_keep_the_inclusive_cutoff() {
    let mut rng = common::Rng::new(common::SEED);
    let q: Vec<_> = rng.bytes(16384).into_iter().map(|b| b % 251).collect();
    let gap = 512;
    for extra in [255, 256, 257] {
        let mut t = q.clone();
        for i in 0..extra {
            t[(q.len() - 1) * i / (extra - 1)] = 255;
        }
        t.splice(q.len() / 3..q.len() / 3, [255; 512]);
        // Each absent 255 costs one edit, including the inserted run.
        let d = gap + extra;
        assert_eq!(distance(&q, &t), Ok(d));
        assert_eq!(distance_at_most(&q, &t, d - 1), Ok(None));
        assert_eq!(distance_at_most(&q, &t, d), Ok(Some(d)));
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        assert_eq!(distance_at_most(&t, &q, 2 * d), Ok(Some(d)));
        #[cfg(edlib_counters)]
        {
            let work = rust_edlib::counters::snapshot();
            assert_eq!(work.single_gap_attempts, 1);
            assert_eq!(work.single_gap_bounds, u64::from(extra <= 256));
        }
    }
}

#[test]
fn the_first_literal_edit_can_cross_later_mismatch_classes() {
    let mut q = vec![0; 8192];
    q[0] = 255;
    let mut t = vec![0; q.len()];
    for byte in t.iter_mut().skip(63).step_by(64) {
        *byte = 255;
    }
    // If the initial 255 is matched instead of changed or deleted,
    // reaching the first possible match costs 63 leading insertions.
    let d = 129;
    for (a, b) in [(&q, &t), (&t, &q)] {
        assert_eq!(GlobalProbe::new(a, b).diagonal_score(), None);
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        assert_eq!(distance(a, b), Ok(d));
        assert_eq!(distance_at_most(a, b, d - 1), Ok(None));
        assert_eq!(distance_at_most(a, b, d), Ok(Some(d)));
        #[cfg(edlib_counters)]
        {
            let work = rust_edlib::counters::snapshot();
            assert_eq!(work.wave_attempts + work.words, 0);
        }
        let equality = [rust_edlib::EqualityPair::new(0, 255)];
        assert_eq!(
            rust_edlib::score(a, b, AlignmentMode::Global, Some(0), &equality),
            Ok(Some(0))
        );
    }
}
