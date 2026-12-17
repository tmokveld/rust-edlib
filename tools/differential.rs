// bash tools/differential.sh [current [avx2|avx512|both|native-avx2|native|neon|neon-native]]
// bash tools/differential.sh V0.5.1_DIR [default|avx2|avx512|both|native-avx2|native]
// bash tools/differential.sh avx2 avx512
// Compile this same public-API consumer against each independent rlib.
// check [--paths FILE] runs the corpus; --audit* flags isolate native dispatch.
// check score|path|runs QUERY TARGET none|CUTOFF reads two raw byte files.
#[cfg(any(edlib_batch, edlib_neon))]
#[path = "differential/batch.rs"]
mod batch;
#[path = "../tests/common/mod.rs"]
mod common;
#[cfg(edlib_neon)]
#[path = "differential/neon.rs"]
mod neon;
#[cfg(not(edlib_legacy))]
#[path = "differential/search.rs"]
mod search;

use common::{
    Expected, MODES, Rng, Snapshot, TASKS, assert_snapshot, check_literal, limits, quadratic,
    replay, replay_runs,
};
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentMode::*, AlignmentTask, EditOperation, EqualityPair,
    align, align_runs, distance, distance_at_most, distance_with_hint,
};
use std::fs::File;
use std::io::{BufWriter, Write};

fn global_expected(n: usize, distance: usize) -> Expected {
    Expected {
        distance,
        ends: vec![n as isize - 1],
        starts: vec![0],
    }
}

// Every 128 costs one: equality is symmetric but not transitive. All other
// columns match directly; any excess query bytes also cost one apiece.
fn configured_trace<const M: usize>(n: usize, stride: usize, task: AlignmentTask) {
    let pairs = [
        EqualityPair::new(0, 255),
        EqualityPair::new(255, 128),
        EqualityPair::new(1, 254),
    ];
    let mut q = [0; M];
    let mut t = [255; M];
    for byte in t[stride - 1..n].iter_mut().step_by(stride) {
        *byte = 128;
    }
    let expected = global_expected(n, M - n + n / stride);
    for sparse in [false, true] {
        if sparse {
            // The first column generates a minus carry in word zero. No
            // later word matches 254, so it ripples across whole groups.
            q[0] = 1;
            t[0] = 254;
        }
        let config = AlignConfig {
            task,
            max_distance: Some(expected.distance),
            additional_equalities: &pairs,
            ..Default::default()
        };
        let result = align(&q, &t[..n], &config).unwrap();
        assert_snapshot(&q, &t[..n], &config, &expected, &Snapshot::capture(&result));
    }
}

// The strict audit runs these separately: even a path-only call can issue
// a distance prepass before recording a trace.
fn audit_distance() {
    configured_trace::<8192>(8192, 4, AlignmentTask::Distance);
}

fn audit_paths() {
    // Force checkpoints even with band-aware storage, then a wide trace
    // leaf independent of the distances chosen at the checkpoint cuts.
    configured_trace::<8192>(8192, 4, AlignmentTask::Path);
    configured_trace::<1280>(1280, 2, AlignmentTask::Path);
    for n in [95, 96, 97] {
        configured_trace::<513>(n, 4, AlignmentTask::Path);
    }
}

fn audit_cases() {
    audit_distance();
    configured_trace::<1280>(1280, 2, AlignmentTask::Distance);
    audit_paths();
    #[cfg(not(edlib_legacy))]
    search::exercise();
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
            if pairs.is_empty()
                && let Some(span) = check_literal(q, t, mode, limit, &expected)
            {
                println!("locate {mode:?} {limit:?} {span:?}");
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
        for edits in [63, 64, 65, 94, 95, 96, 97, 191, 192, 193, 255, 256, 257] {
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
        // partial four- and eight-word groups. Include non-transitive chains.
        let pairs = [
            EqualityPair::new(0, 255),
            EqualityPair::new(255, 128),
            EqualityPair::new(7, 8),
        ];
        for m in [
            447, 448, 449, 511, 512, 513, 575, 576, 577, 1023, 1024, 1025, 191, 192, 193, 255, 256,
            257, 319, 320, 321, 383, 384, 385,
        ] {
            let mut q = rng.bytes(m);
            for x in &mut q {
                *x &= 3;
            }
            for n in [15, 16, 17, 31, 32, 33, 95, 96, 97] {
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

        // Wide bands, including a high-bit-only match followed by empty
        // words. Compare both carry strategies to DP with unknown symbols,
        // non-transitive partners and a partial last strip in either direction.
        for m in [1279, 1280, 1281] {
            let mut q = vec![0; m];
            let mut t = vec![129; m];
            for i in (0..m).step_by(4) {
                t[i] = 255;
                if i + 1 < m {
                    t[i + 1] = 128;
                }
            }
            for sparse in [false, true] {
                if sparse {
                    q[63] = 1;
                    t[0] = 1;
                }
                for (a, b) in [(&q, &t), (&t, &q)] {
                    self.check(a, b, Global, &pairs, quadratic(a, b, Global, &pairs), None);
                }
            }
        }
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
    let (avx2, avx512f, avx512bw) = (
        is_x86_feature_detected!("avx2"),
        is_x86_feature_detected!("avx512f"),
        is_x86_feature_detected!("avx512bw"),
    );
    #[cfg(not(all(target_arch = "x86_64", target_pointer_width = "64")))]
    let (avx2, avx512f, avx512bw) = (false, false, false);
    let arch = std::env::consts::ARCH;
    eprintln!("runtime avx512f available: {avx512f} ({arch})");
    eprintln!("runtime avx512bw available: {avx512bw} ({arch})");
    eprintln!("runtime avx2 available: {avx2} ({arch})");
    #[cfg(edlib_neon)]
    eprintln!(
        "runtime neon target: {}",
        cfg!(all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little",
            target_pointer_width = "64"
        ))
    );
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let paths = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--paths" => Some(BufWriter::new(File::create(path).unwrap())),
        #[cfg(edlib_neon)]
        [flag] if flag == "--audit-neon" => {
            search::exercise();
            batch::exercise();
            return neon::exercise();
        }
        #[cfg(edlib_neon)]
        [flag] if flag == "--fallback-neon" => return neon::fallback(),
        #[cfg(not(edlib_legacy))]
        [flag] if flag == "--audit-bands" => return search::moving_band(),
        [flag, role @ ..] if flag == "--audit" || flag == "--audit-avx2" => {
            let (isa, available) = if flag == "--audit-avx2" {
                ("AVX2", avx2)
            } else {
                ("AVX-512F", avx512f)
            };
            if !available {
                eprintln!("native audit requires x86-64 with runtime {isa} support");
                std::process::exit(1);
            }
            return match role {
                [] => audit_cases(),
                [task] if task == "distance" => audit_distance(),
                [task] if task == "path" => audit_paths(),
                #[cfg(not(edlib_legacy))]
                [task] if task == "infix" => search::exercise(),
                _ => panic!("expected distance, path or infix"),
            };
        }
        _ => return inspect(&args),
    };
    audit_cases();
    #[cfg(any(edlib_batch, edlib_neon))]
    batch::exercise();
    #[cfg(edlib_neon)]
    {
        neon::exercise();
        neon::fallback();
    }
    let mut corpus = Corpus { paths };
    corpus.run();
    if let Some(mut paths) = corpus.paths {
        paths.flush().unwrap();
    }
}
