// bash tools/differential.sh [current [avx512|native]]
// bash tools/differential.sh V0.5.1_DIR [default|avx512|native]
// Compile this same public-API consumer against each independent rlib.
// check [--paths FILE] runs the corpus; check --audit isolates native dispatch.
// check score|path|runs QUERY TARGET none|CUTOFF reads two raw byte files.
#[path = "../tests/common/mod.rs"]
mod common;

use common::{Expected, MODES, Rng, Snapshot, TASKS, assert_snapshot, limits, quadratic, replay};
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentMode::*, AlignmentTask, EditOperation, EqualityPair,
    RunAlignment, align, align_runs, distance, distance_at_most, distance_with_hint,
    infix_distance, infix_distance_at_most, infix_locate, infix_locate_at_most, prefix_distance,
    prefix_distance_at_most, prefix_locate, prefix_locate_at_most, suffix_distance,
    suffix_distance_at_most, suffix_locate, suffix_locate_at_most,
};
use std::fs::File;
use std::io::{BufWriter, Write};

fn replay_runs(q: &[u8], t: &[u8], pairs: &[EqualityPair], hit: &RunAlignment) {
    assert!(hit.runs.windows(2).all(|w| w[0].op != w[1].op));
    let ops = hit.runs.iter().flat_map(|r| {
        assert!(r.len > 0);
        std::iter::repeat_n(r.op as u8, r.len)
    });
    replay(q, t, pairs, hit.target.clone(), hit.score, ops).unwrap();
}

fn global_expected(n: usize, distance: usize) -> Expected {
    Expected {
        distance,
        ends: vec![n as isize - 1],
        starts: vec![0],
    }
}

// Deliberately just two calls: a distance and one inclusive unit traceback.
// Every 128 costs one, since equality is symmetric but not transitive. The
// full trace exceeds the checkpoint budget even with a band-aware layout.
fn configured_trace() {
    let q = [0; 8192];
    let mut t = [255; 8192];
    for byte in t.iter_mut().step_by(16) {
        *byte = 128;
    }
    let pairs = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    let expected = global_expected(t.len(), 512);
    for task in [AlignmentTask::Distance, AlignmentTask::Path] {
        let config = AlignConfig {
            task,
            max_distance: Some(expected.distance),
            additional_equalities: &pairs,
            ..Default::default()
        };
        let result = align(&q, &t, &config).unwrap();
        assert_snapshot(&q, &t, &config, &expected, &Snapshot::capture(&result));
    }
}

fn check_literal(
    q: &[u8],
    t: &[u8],
    mode: AlignmentMode,
    limit: Option<usize>,
    expected: &Expected,
) {
    let score = match (mode, limit) {
        (Global, None) => Some(distance(q, t).unwrap()),
        (Global, Some(k)) => distance_at_most(q, t, k).unwrap(),
        (Prefix, None) => Some(prefix_distance(q, t).unwrap()),
        (Prefix, Some(k)) => prefix_distance_at_most(q, t, k).unwrap(),
        (Suffix, None) => Some(suffix_distance(q, t).unwrap()),
        (Suffix, Some(k)) => suffix_distance_at_most(q, t, k).unwrap(),
        (Infix, None) => Some(infix_distance(q, t).unwrap()),
        (Infix, Some(k)) => infix_distance_at_most(q, t, k).unwrap(),
    };
    let d = expected.distance;
    assert_eq!(score, limit.is_none_or(|k| d <= k).then_some(d));
    let location = match (mode, limit) {
        (Global, _) => return,
        (Prefix, None) => Some(prefix_locate(q, t).unwrap()),
        (Prefix, Some(k)) => prefix_locate_at_most(q, t, k).unwrap(),
        (Suffix, None) => Some(suffix_locate(q, t).unwrap()),
        (Suffix, Some(k)) => suffix_locate_at_most(q, t, k).unwrap(),
        (Infix, None) => Some(infix_locate(q, t).unwrap()),
        (Infix, Some(k)) => infix_locate_at_most(q, t, k).unwrap(),
    };
    assert_eq!(location.as_ref().map(|hit| hit.score), score);
    if let Some(hit) = location {
        // Single-location searches may choose an optimal empty span even when
        // all-endpoint reporting omits offset zero for a whole-word query.
        match mode {
            Prefix => assert_eq!(hit.target.start, 0),
            Suffix => assert_eq!(hit.target, expected.starts[0]..t.len()),
            _ => (),
        }
        assert_eq!(
            quadratic(q, &t[hit.target.clone()], Global, &[]).distance,
            d
        );
        println!("locate {mode:?} {limit:?} {:?}", hit.target);
    }
}

struct Corpus {
    paths: Option<BufWriter<File>>,
}

impl Corpus {
    fn check(
        &mut self,
        q: &[u8],
        t: &[u8],
        mode: AlignmentMode,
        pairs: &[EqualityPair],
        expected: Expected,
        legacy: Option<&[EditOperation]>,
    ) {
        let (m, n, d) = (q.len(), t.len(), expected.distance);
        if mode == Global && pairs.is_empty() {
            let hints = [0, m.abs_diff(n), d.saturating_sub(1), usize::MAX];
            for (i, &hint) in hints.iter().enumerate() {
                if !hints[..i].contains(&hint) {
                    assert_eq!(distance_with_hint(q, t, hint).unwrap(), d);
                }
            }
        }
        for limit in limits(d) {
            if pairs.is_empty() {
                check_literal(q, t, mode, limit, &expected);
            }
            let score = limit.is_none_or(|k| d <= k).then_some(d);
            for task in TASKS {
                let config = AlignConfig {
                    mode,
                    task,
                    max_distance: limit,
                    additional_equalities: pairs,
                };
                let result = align(q, t, &config).unwrap();
                let snapshot = Snapshot::capture(&result);
                // Check every task and bound, including absence of starts,
                // ends and path on a miss. Replay against the first span.
                assert_snapshot(q, t, &config, &expected, &snapshot);
                if let Some(path) = result.path() {
                    if let Some(pinned) = legacy {
                        assert!(path == pinned, "legacy tie changed: {m} {n} {limit:?}");
                    }
                    if limit.is_none() {
                        println!(
                            "{mode:?} {m} {n} {d} {:?} {:?}",
                            result.end_locations(),
                            result.start_locations().unwrap()
                        );
                    }
                    if let Some(out) = &mut self.paths {
                        writeln!(
                            out,
                            "{mode:?} {m} {n} {limit:?}\t{}",
                            snapshot.extended.unwrap()
                        )
                        .unwrap();
                    }
                }
            }
            let hit = align_runs(q, t, mode, limit, pairs).unwrap();
            assert_eq!(hit.as_ref().map(|h| h.score), score);
            if let Some(hit) = hit {
                match mode {
                    Global => assert_eq!(hit.target, 0..n),
                    Prefix => assert_eq!(hit.target.start, 0),
                    Suffix => assert_eq!(hit.target, expected.starts[0]..n),
                    Infix => (),
                }
                replay_runs(q, t, pairs, &hit);
                // Compare ranges across binaries, not run operations against
                // unit operations: they may use different optimal scripts.
                println!("runs {mode:?} {limit:?} {} {:?}", hit.score, hit.target);
            }
        }
    }

    fn oracle(&mut self, q: &[u8], t: &[u8], pairs: &[EqualityPair]) {
        for mode in MODES {
            self.check(q, t, mode, pairs, quadratic(q, t, mode, pairs), None);
        }
    }

    // Keep the original large, seeded global corpus without quadratic DP.
    // Each process replays against its unbounded score, then we diff scores.
    fn both(&mut self, a: &[u8], b: &[u8]) {
        for (q, t) in [(a, b), (b, a)] {
            let expected = global_expected(t.len(), distance(q, t).unwrap());
            self.check(q, t, Global, &[], expected, None);
        }
    }

    fn legacy_ties(&mut self) {
        use EditOperation::{Delete, Insert, Match, Mismatch};
        let mut pin = |q: &[u8], t: &[u8], pairs: &[EqualityPair], ops: &[EditOperation]| {
            self.check(
                q,
                t,
                Global,
                pairs,
                quadratic(q, t, Global, pairs),
                Some(ops),
            );
        };
        pin(b"ba", b"bbaa", &[], &[Match, Delete, Match, Delete]);
        let pairs = [EqualityPair::new(0, 255), EqualityPair::new(0, 128)];
        let long = [128, 0, 255, 0, 128];
        pin(
            &[255],
            &long,
            &pairs,
            &[Delete, Match, Delete, Delete, Delete],
        );
        pin(
            &long,
            &[255],
            &pairs,
            &[Insert, Match, Insert, Insert, Insert],
        );

        // One legacy split: prefer the right leaf on a tie, then the first
        // diagonal inside it. Do not pin the coalesced API to this placement.
        let mut long = vec![0; 40_000];
        let mut path = vec![Delete; long.len()];
        path[20_000] = Mismatch;
        pin(&[255], &long, &[], &path);
        for i in [2, 20_003, 20_007] {
            long[i] = 255;
        }
        path[20_000] = Delete;
        path[20_003] = Match;
        pin(&[255], &long, &[], &path);
    }

    fn run(&mut self) {
        self.legacy_ties();
        self.oracle(b"", b"", &[]);
        self.oracle(b"", &[255, 0, 128], &[]);
        self.oracle(&[255, 0, 128], b"", &[]);
        let alphabet: Vec<_> = (0..=255).collect();
        self.oracle(&alphabet, &alphabet, &[]);
        for m in [63, 64, 65, 127, 128, 129] {
            self.oracle(&vec![b'A'; m], &[b'B'; 137], &[]);
        }
        self.oracle(b"AAA", &[b'A'; 257], &[]);
        self.oracle(b"AA", b"BABBABBA", &[]);
        self.oracle(b"ABC", b"XXXXXXXXXABXXABCABC", &[]);
        self.oracle(b"AAA", b"AA", &[]);

        // Same tied indel in a full trace, a backend-dependent thin trace,
        // and a rectangle too long even for a thin trace.
        for m in [512, 2048, 16_384] {
            let t = vec![b'A'; m + 1];
            self.check(&t[..m], &t, Global, &[], global_expected(t.len(), 1), None);
        }

        let mut rng = Rng::new(0xc6a4_a793_5bd1_e995);
        for n in [
            1, 7, 8, 9, 31, 32, 33, 63, 64, 65, 127, 128, 129, 447, 448, 449, 511, 512, 513, 575,
            576, 577, 1023, 1024, 1025,
        ] {
            let q = rng.bytes(n);
            self.both(&q, &rng.bytes(n + 1));
            self.both(&q, &q[1..]);
        }
        for i in 0..96 {
            let n = rng.next() as usize % 1200;
            let m = rng.next() as usize % 1400;
            let mut q = rng.bytes(n);
            let mut t = rng.bytes(m);
            if i % 2 == 0 {
                for x in q.iter_mut().chain(&mut t) {
                    *x &= 3;
                }
            }
            self.both(&q, &t);
        }
        // Carry propagation over all-one words; narrow moving bands and splits.
        let q = vec![0; 8193];
        let mut t = q.clone();
        for i in (0..t.len()).step_by(997) {
            t[i] = 255;
        }
        t.insert(17, 128);
        self.both(&q, &t);
        // Closed-form sparse substitutions around the first word and its rounded
        // trace capacity. Every 255 requires a distinct edit, in either direction.
        let q: Vec<_> = rng.bytes(7137).into_iter().map(|x| x % 255).collect();
        for edits in [63, 64, 65, 94, 95, 96, 97] {
            let mut t = q.clone();
            for byte in t.iter_mut().step_by(q.len() / edits).take(edits) {
                *byte = 255;
            }
            assert_eq!(distance(&q, &t).unwrap(), edits);
            self.both(&q, &t);
        }
        // A quiet sample followed by a high-cost suffix: a too-small projected
        // retry budget must widen again. Reverse order covers the opposite skew.
        let mut a = rng.bytes(2433);
        let mut b = a.clone();
        b[0] ^= 1;
        for x in &mut b[900..] {
            *x ^= 255;
        }
        self.both(&a, &b);
        a.reverse();
        b.reverse();
        self.both(&a, &b);
        // Exactly 1500 planted edits, mixed substitutions, insertions and deletions.
        // Their number is not assumed to be the optimum.
        let q = rng.bytes(10_000);
        let mut t = Vec::new();
        for (i, &x) in q.iter().enumerate() {
            match i % 20 {
                0 => t.push(x ^ 255),
                8 => (),
                15 => t.extend([x, 128]),
                _ => t.push(x),
            }
        }
        self.both(&q, &t);

        // Cross the dispatch and strip widths with partial final words and
        // partial eight-word groups. Include partner-only non-transitive chains.
        let pairs = [
            EqualityPair::new(0, 255),
            EqualityPair::new(255, 128),
            EqualityPair::new(7, 8),
        ];
        for m in [
            447, 448, 449, 511, 512, 513, 575, 576, 577, 1023, 1024, 1025,
        ] {
            let mut q = rng.bytes(m);
            for x in &mut q {
                *x &= 3;
            }
            for n in [15, 16, 17, 31, 32, 33] {
                let mut t = rng.bytes(n);
                for x in &mut t {
                    *x &= 3;
                }
                t[0] = 255;
                t[n - 1] = 128;
                for eq in [&[][..], &pairs[..]] {
                    self.check(&q, &t, Global, eq, quadratic(&q, &t, Global, eq), None);
                }
            }
        }
        let mut q = rng.bytes(513);
        for x in &mut q {
            *x &= 3;
        }
        let mut t = q.clone();
        for x in t.iter_mut().step_by(5) {
            *x = if *x == 0 { 255 } else { 128 };
        }
        self.oracle(&q, &t, &pairs);
        self.oracle(&t, &q, &pairs);
    }
}

// Single-call, non-timed dispatch inspection. Never call distance when
// inspecting path-only or runs-only dispatch.
fn inspect(args: &[std::ffi::OsString]) {
    assert_eq!(
        args.len(),
        4,
        "usage: check score|path|runs QUERY TARGET none|CUTOFF"
    );
    let q = std::fs::read(&args[1]).unwrap();
    let t = std::fs::read(&args[2]).unwrap();
    let limit = (args[3] != "none").then(|| args[3].to_str().unwrap().parse::<usize>().unwrap());
    let score = match args[0].to_str().unwrap() {
        "score" => match limit {
            Some(k) => distance_at_most(&q, &t, k).unwrap(),
            None => Some(distance(&q, &t).unwrap()),
        },
        "path" => {
            let config = AlignConfig {
                task: AlignmentTask::Path,
                max_distance: limit,
                ..Default::default()
            };
            let a = align(&q, &t, &config).unwrap();
            if let Some(d) = a.edit_distance() {
                assert!(a.locations().unwrap().eq([0..t.len()]));
                let ops = a.path().unwrap().iter().map(|&op| op as u8);
                replay(&q, &t, &[], 0..t.len(), d, ops).unwrap();
            }
            a.edit_distance()
        }
        "runs" => align_runs(&q, &t, Global, limit, &[]).unwrap().map(|h| {
            assert_eq!(h.target, 0..t.len());
            replay_runs(&q, &t, &[], &h);
            h.score
        }),
        _ => panic!("expected score, path or runs"),
    };
    println!("{score:?}");
}

fn main() {
    #[cfg(all(target_arch = "x86_64", target_pointer_width = "64"))]
    let available = is_x86_feature_detected!("avx512f");
    #[cfg(not(all(target_arch = "x86_64", target_pointer_width = "64")))]
    let available = false;
    eprintln!(
        "runtime avx512f available: {available} ({})",
        std::env::consts::ARCH
    );
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let paths = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--paths" => Some(BufWriter::new(File::create(path).unwrap())),
        [flag] if flag == "--audit" => {
            assert!(
                available,
                "native audit requires x86-64 with runtime AVX-512F support"
            );
            return configured_trace();
        }
        _ => return inspect(&args),
    };
    configured_trace();
    let mut corpus = Corpus { paths };
    corpus.run();
    if let Some(mut paths) = corpus.paths {
        paths.flush().unwrap();
    }
}
