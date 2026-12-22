mod common;
#[path = "common/incremental.rs"]
mod oracle;

use common::{Rng, SEED, binary_strings, mutated};
use oracle::{Oracle, compare};
use rust_edlib::IncrementalGlobal;

#[test]
fn empty_inputs_and_all_short_binary_prefixes() {
    compare(&[], b"", 0);
    compare(&[], b"target", 3);
    compare(&[b"", b"", b""], b"target", 6);
    let mut mostly_empty: [&[u8]; 34] = [b""; 34];
    mostly_empty[17] = &[b'T'; 65];
    compare(&mostly_empty, b"TARGET", 1);
    let inputs = binary_strings(4);
    let queries: Vec<_> = inputs.iter().map(Vec::as_slice).collect();
    for target in &inputs {
        compare(&queries, target, target.len() / 2);
    }
}

#[test]
fn all_256_bytes_are_literal_in_either_order() {
    let bytes: Vec<_> = (0..=255).collect();
    let reverse: Vec<_> = bytes.iter().rev().copied().collect();
    let mut queries: Vec<_> = bytes.chunks_exact(1).collect();
    queries.extend([bytes.as_slice(), reverse.as_slice(), &[], &bytes[255..]]);
    compare(&queries, &bytes, 127);
    queries.reverse();
    compare(&queries, &reverse, 128);
}

#[test]
fn exact_matches_misses_and_single_edits_in_repeats() {
    let target = b"AC".repeat(96);
    let mut inserted = target.clone();
    inserted.insert(64, b'!');
    let mut deleted = target.clone();
    deleted.remove(127);
    let mut changed = target.clone();
    changed[128] = 255;
    let queries: &[&[u8]] = &[
        &target,
        &[b'X'; 192],
        &inserted,
        &deleted,
        &changed,
        &[b'A'; 192],
        &target[1..],
        &target,
    ];
    compare(queries, &target, 63);
}

#[test]
fn single_queries_around_word_and_vector_boundaries() {
    let mut rng = Rng::new(SEED);
    let bytes = rng.bytes(1025);
    let target = mutated(&mut rng, &bytes);
    for m in [
        0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255,
        256, 257, 511, 512, 513, 1023, 1024, 1025,
    ] {
        let n = target.len().min(m + 7);
        compare(&[&bytes[..m]], &target[..n], n / 2);
    }
}

#[test]
fn full_groups_and_tails_keep_overlapping_queries_distinct() {
    let mut rng = Rng::new(SEED);
    for (m, lanes) in [
        (8, 64),
        (16, 32),
        (32, 16),
        (64, 2),
        (64, 4),
        (64, 8),
        (64, 32),
        (65, 2),
        (65, 4),
        (65, 8),
        (129, 16),
        (129, 32),
    ] {
        let target = rng.bytes(m + lanes);
        let queries: Vec<_> = target.windows(m).collect();
        for count in lanes - 1..=lanes + 1 {
            compare(&queries[..count], &target, m);
        }
    }
}

#[test]
fn staggered_lengths_and_duplicates_survive_query_reordering() {
    let mut bytes = Rng::new(SEED).bytes(324);
    for byte in &mut bytes {
        *byte &= 3;
    }
    // Interleave 17 queries of each word count, varying the final bit in
    // each group. The same duplicates end up in different lanes on reversal.
    let mut queries: Vec<_> = (0..68)
        .map(|i| {
            let m = 64 * (i % 4) + 1 + (31 * i) % 64;
            &bytes[i..i + m]
        })
        .collect();
    queries.push(&[]);
    queries.push(queries[3]);
    queries.push(queries[0]);
    compare(&queries, &bytes[..270], 0);
    queries.reverse();
    compare(&queries, &bytes[..270], 191);
}

#[test]
fn unequal_lane_heights_and_scalar_tails() {
    let mut rng = Rng::new(SEED);
    let bytes = rng.bytes(640);
    // Eight and six words fit together, but the five-word outlier does not.
    // The shorter lanes need several leading words with zero vertical deltas.
    let lengths = [
        512, 357, 481, 493, 320, 511, 0, 452, 509, 490, 1, 454, 374, 478, 385, 322, 501, 421, 459,
        64, 65, 321, 33,
    ];
    let queries: Vec<_> = lengths
        .iter()
        .enumerate()
        .map(|(i, &m)| &bytes[i..i + m])
        .collect();
    compare(&queries, &bytes, 273);
}

#[test]
fn isolated_matches_carry_across_many_empty_mask_words() {
    let inputs: Vec<_> = (0..9)
        .map(|lane| {
            let mut q = vec![0; 4097 + lane];
            q[lane] = 1 + lane as u8;
            q[2048] = 255;
            q[4096 + lane] = 128 + lane as u8;
            q
        })
        .collect();
    let queries: Vec<_> = inputs.iter().map(Vec::as_slice).collect();
    let mut target = [0; 131];
    target[..9].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    target[64] = 255;
    target[129] = 136;
    compare(&queries, &target, 65);
}

#[test]
fn distances_keep_growing_past_the_best_prefix_and_u16() {
    let target: Vec<_> = (0..=255).cycle().take(65_537).collect();
    let queries: &[&[u8]] = &[
        b"", b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h", b"\0\xff",
    ];
    compare(queries, &target, 65_535);
}

#[test]
fn preparation_outlives_inputs_and_supports_repeated_slice_extensions() {
    let prepared = {
        let data = b"ACGT".to_vec();
        IncrementalGlobal::new(&[&data, &data[1..], b""]).unwrap()
    };
    let mut dp = Oracle::new(&[b"ACGT", b"CGT", b""]);
    let mut bytes = prepared.start().unwrap();
    let mut slices = prepared.start().unwrap();
    for chunk in [b"".as_slice(), b"A", b"CG", b"", b"T", b"GATTACA", b""] {
        dp.walk(&mut bytes, chunk);
        slices.extend(chunk).unwrap();
        dp.check(&slices);
    }
}

#[test]
fn forks_in_both_orders_reuse_storage_across_different_preparations() {
    let a: &[&[u8]] = &[b"", b"A", &[b'A'; 65], b"ACGT"];
    let b: &[&[u8]] = &[b"", b"B", &[b'B'; 65], b"BCGT"];
    let first = IncrementalGlobal::new(a).unwrap();
    let second = IncrementalGlobal::new(b).unwrap();
    let empty = IncrementalGlobal::new(&[]).unwrap();
    let mut reused = empty.start().unwrap();
    for (prepared, queries) in [(&first, a), (&second, b), (&empty, &[]), (&first, a)] {
        let mut parent = prepared.start().unwrap();
        let mut dp = Oracle::new(queries);
        for chunk in [b"".as_slice(), b"AC", &[b'B'; 61], b"A", b"B", b"CGT"] {
            dp.walk(&mut parent, chunk);
            for reverse in [false, true] {
                let mut fresh = parent.clone();
                reused.clone_from(&parent);
                let mut branches = [
                    (&mut fresh, dp.clone(), b"AAAAA".as_slice()),
                    (&mut reused, dp.clone(), b"BBCGTB".as_slice()),
                ];
                if reverse {
                    branches.reverse();
                }
                for (state, expected, suffix) in &mut branches {
                    expected.walk(state, suffix);
                }
                for (state, expected, _) in branches {
                    expected.check(state);
                }
                dp.check(&parent);
            }
        }
    }
}

#[test]
fn shared_forks_outlive_the_preparation_and_change_query_sets_on_reuse() {
    use std::sync::Arc;

    let mut trunk = Arc::new(IncrementalGlobal::new(&[b"AC", b"ACGT"]).unwrap())
        .start_shared()
        .unwrap();
    trunk.extend(b"AC").unwrap();
    let mut fork = trunk.clone();
    let worker = std::thread::spawn(move || {
        fork.extend(b"GT").unwrap();
        fork
    });
    trunk.push(b'C').unwrap();
    assert_eq!(trunk.distances(), &[1, 2]);
    let mut fork = worker.join().unwrap();
    assert_eq!(fork.distances(), &[2, 0]);

    let prepared = IncrementalGlobal::new(&[b"ACC", b"", b"C"]).unwrap();
    let mut borrowed = prepared.start().unwrap();
    fork.clone_from(&borrowed);
    fork.extend(b"ACC").unwrap();
    assert_eq!(fork.distances(), &[0, 3, 2]);
    borrowed.clone_from(&trunk);
    drop(trunk);
    borrowed.push(b'T').unwrap();
    assert_eq!(borrowed.distances(), &[2, 1]);
}

#[test]
fn compacted_queries_resume_across_packets_and_forks() {
    for width in [8, 16, 32, 64, 65, 129] {
        // Interleaved completion, duplicates, a partial final packet, and
        // lanes that cannot settle until the second or third symbol appears.
        let input: Vec<Vec<u8>> = (0..37)
            .map(|i| {
                let n = if i % 7 == 0 { width } else { i * 13 % width };
                vec![[0, 255, 7][i % 3]; n]
            })
            .collect();
        let queries: Vec<_> = input.iter().map(Vec::as_slice).collect();
        let profile = std::sync::Arc::new(IncrementalGlobal::new(&queries).unwrap());
        let mut state = profile.start_shared().unwrap();
        let mut single = state.clone();
        let mut oracle = Oracle::new(&queries);
        for chunk in [
            &[0; 17][..],
            &[0; 192],
            &[255; 63],
            &[7; 1],
            &[255; 257],
            &[7; 256],
            &[0; 65],
        ] {
            let mut before = state.clone();
            state.extend(chunk).unwrap();
            oracle.walk(&mut single, chunk);
            oracle.check(&state);
            before.clone_from(&state);
            before.push(7).unwrap();
            let mut other = single.clone();
            oracle.clone().walk(&mut other, &[7]);
            assert_eq!(before.distances(), other.distances());
            oracle.check(&state);
        }
    }
}

#[test]
fn settled_queries_survive_every_change_of_schedule() {
    // Settled lanes stop moving in one schedule and advance in another. Vary
    // the live count around the limits, then alternate the call sizes.
    let unit = b"ACGTTGCA";
    let target: Vec<_> = unit.iter().copied().cycle().take(832).collect();
    for (m, count) in [(8, 40), (16, 33), (32, 64), (64, 9), (129, 32), (400, 17)] {
        for live in [0, 1, 2, 3, count / 8, count / 4, count / 2, count - 1, count] {
            let input: Vec<_> = (0..count)
                .map(|i| {
                    // Leave one empty query, which never has a live word.
                    let len = if i == 5 { 0 } else { m - i % 3 };
                    let mut q = target[..len].to_vec();
                    if (i + 1) * live / count != i * live / count
                        && let Some(last) = q.last_mut()
                    {
                        *last = b'N';
                    }
                    q
                })
                .collect();
            let queries: Vec<_> = input.iter().map(Vec::as_slice).collect();
            let profile = IncrementalGlobal::new(&queries).unwrap();
            let mut state = profile.start().unwrap();
            let mut pushed = profile.start().unwrap();
            let mut oracle = Oracle::new(&queries);
            let mut rest = &target[..];
            for n in [448, 1, 5, 40, 17, 1, 64, 3, 130, 1, 62] {
                let (chunk, tail) = rest.split_at(n);
                rest = tail;
                state.extend(chunk).unwrap();
                oracle.walk(&mut pushed, chunk);
                oracle.check(&state);
            }
            // The missing byte settles the remaining queries.
            for chunk in [b"N".as_slice(), b"A", &target[..70], b"C"] {
                state.extend(chunk).unwrap();
                oracle.walk(&mut pushed, chunk);
                oracle.check(&state);
            }
        }
    }
}

#[test]
fn ragged_fields_mix_all_bytes_and_alternate_chunk_sizes() {
    let mut rng = Rng::new(SEED);
    for width in [8, 16] {
        let input: Vec<_> = (0..41).map(|i| rng.bytes(width - i % width)).collect();
        let queries: Vec<_> = input.iter().map(Vec::as_slice).collect();
        let mut target = rng.bytes(2049);
        target.extend(input.iter().flatten());
        target.extend([0xff; 1024]);
        compare(&queries, &target, 63);
        compare(&queries, &target, 2049);
    }
}

#[test]
fn randomized_mixed_queries_and_forks_match_every_prefix() {
    let mut rng = Rng::new(SEED);
    for case in 0..64 {
        let mask = [1, 3, 15, 255][case % 4];
        let n = (rng.next() % 193) as usize;
        let mut target = rng.bytes(n);
        for byte in &mut target {
            *byte &= mask;
        }
        let inputs: Vec<_> = (0..rng.next() % 19)
            .map(|i| {
                if i % 3 == 0 {
                    mutated(&mut rng, &target)
                } else {
                    let m = (rng.next() % 193) as usize;
                    (0..m).map(|_| rng.next() as u8 & mask).collect()
                }
            })
            .collect();
        let queries: Vec<_> = inputs.iter().map(Vec::as_slice).collect();
        compare(&queries, &target, rng.next() as usize % (n + 1));
    }
}
