// Built by controls.sh for the native panel only. Both portable and NEON
// libraries get this same consumer, without instrumentation in timing runs.
#[path = "../batch_op.rs"]
mod batch_op;
use super::{DNA, dna_reference, mixed_query, next_random, replay};
use batch_op::BatchOp;
use rust_edlib::{
    AlignConfig, AlignmentTask, EqualityPair, InfixQuery, ShortInfixBatch, ShortOverhang, align,
    distance, infix_distance,
};
use std::hash::DefaultHasher;
use std::hint::black_box;
use std::ops::ControlFlow::{Break, Continue};

struct Row {
    name: &'static str,
    seed: u32,
    m: usize,
    n: usize,
    queries: usize,
    k: Option<usize>,
}

impl Row {
    // Retain the first result for validation or subsequent prepared scans.
    // Only repeated calls and their destructors are inside the timed region.
    fn measure<R>(&self, api: &str, call: impl Fn() -> R, report: impl FnOnce(&R)) -> R {
        #[cfg(edlib_heap)]
        let base = super::heap::begin();
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        let first = black_box(call());
        #[cfg(edlib_heap)]
        let (allocs, peak, retained) = super::heap::end(base);
        #[cfg(edlib_counters)]
        let work = super::work();
        print!(
            "{}/{api}\t{}\t{}\t{}\t{}\t",
            self.name, self.seed, self.m, self.n, self.queries
        );
        match self.k {
            Some(k) => print!("{k}\t"),
            None => print!("-\t"),
        }
        report(&first);
        #[cfg(edlib_heap)]
        println!("\t{allocs}\t{peak}\t{retained}");
        #[cfg(edlib_counters)]
        super::print_work(
            work,
            #[cfg(edlib_schedule)]
            rust_edlib::counters::take_passes(),
        );
        #[cfg(not(any(edlib_heap, edlib_counters)))]
        {
            let (calls, ns) = super::sample(1, || {
                black_box(&call());
            });
            print!("\t{calls}\t{ns:.1}");
            // Don't credit preparation or a callback break with a full scan.
            if matches!(api, "setup" | "break") {
                println!("\t-\t-\t-\t-\t-");
            } else {
                let per = ns / self.queries as f64;
                let bytes = self.n as f64 * 1e9 / ns;
                let lane_bytes = bytes * self.queries as f64;
                let pairs = lane_bytes * self.m as f64;
                println!(
                    "\t{per:.3}\t{:.1}\t{bytes:.1}\t{lane_bytes:.1}\t{pairs:.1}",
                    1e9 / per
                );
            }
        }
        first
    }

    fn setup<R>(&self, call: impl Fn() -> R) -> R {
        self.measure("setup", call, |_| print!("-\t-"))
    }

    fn score(&self, api: &str, call: impl Fn() -> usize) -> usize {
        self.measure(api, call, |d| print!("{d}\t-"))
    }
}

fn global(seed: u32, name: &'static str, q: &[u8], t: &[u8], trace: bool) {
    let row = Row {
        name,
        seed,
        m: q.len(),
        n: t.len(),
        queries: 1,
        k: None,
    };
    let d = row.score("score", || distance(black_box(q), black_box(t)).unwrap());
    if trace {
        let config = AlignConfig {
            task: AlignmentTask::Path,
            ..Default::default()
        };
        row.measure(
            "trace",
            || align(black_box(q), black_box(t), &config).unwrap(),
            |a| {
                assert_eq!(a.edit_distance(), Some(d));
                assert!(a.locations().unwrap().eq([0..t.len()]));
                // A tied path needn't have identical operations across builds.
                replay(
                    q,
                    t,
                    d,
                    a.path().unwrap().iter().copied(),
                    &mut DefaultHasher::new(),
                );
                print!("{d}\t-");
            },
        );
    }
}

fn singles(seed: u32, smoke: bool) {
    let mut state = seed.wrapping_mul(0x84c9_62b5);
    let dna = dna_reference(if smoke { 4096 } else { 1_000_000 }, state);
    let mut q = dna[..32].to_vec();
    global(seed, "exact", &q, &dna[..32], false);
    q.extend_from_slice(&dna[32..64]);
    q[32] = b'N';
    global(seed, "single", &q, &dna[..64], true);

    for (n, label, ppm, trace) in [
        (256, "mixed-10%", [100_000; 4], false),
        (4096, "mixed-5%", [50_000; 4], true),
        (1024, "cluster-10%", [0, 400_000, 0, 0], true),
        (10_000, "mixed-1%", [10_000; 4], true),
        (100_000, "mixed-1%", [10_000; 4], false),
        (1_000_000, "mixed-0.01%", [100; 4], false),
        (1_000_000, "mixed-0.1%", [1_000; 4], false),
    ] {
        if n <= dna.len() {
            mixed_query(&mut q, &dna[..n], seed, ppm);
            global(seed, label, &q, &dna[..n], trace);
        }
    }
    if !smoke {
        for (n, step, label) in [
            (128, 20, "uniform-5%"),
            (512, 5, "uniform-20%"),
            (4096, 5, "uniform-20%"),
        ] {
            q.clear();
            q.extend_from_slice(&dna[..n]);
            for chunk in q.chunks_mut(step) {
                let i = (next_random(&mut state) >> 8) as usize % chunk.len();
                let old = DNA.iter().position(|&b| b == chunk[i]).unwrap();
                chunk[i] = DNA[(old + 1) % 4];
            }
            global(seed, label, &q, &dna[..n], n >= 512);
        }
        // Keep edits at both ends so trimming doesn't erase the gap.
        q.clear();
        q.extend_from_slice(&dna[..1536]);
        q.extend_from_slice(&dna[2560..4096]);
        q[0] = b'N';
        q[3071] = b'N';
        global(seed, "gap-1024", &q, &dna[..4096], true);
        let repeated = dna[..7].repeat(585);
        q.clone_from(&repeated);
        q.rotate_left(1);
        global(seed, "repetitive", &q, &repeated, false);
        global(seed, "divergent-dna", &dna[..4096], &dna[4096..8192], true);
        global(
            seed,
            "divergent-dna",
            &dna[..10_000],
            &dna[10_000..20_000],
            true,
        );
        let bytes: Vec<_> = (0..2048)
            .map(|_| (next_random(&mut state) >> 24) as u8)
            .collect();
        global(seed, "random-bytes", &bytes[..1024], &bytes[1024..], true);
    }

    let prepared = InfixQuery::new(&dna[..2049]).unwrap();
    let reversed: Vec<_> = dna[..4096].iter().rev().copied().collect();
    let row = Row {
        name: "infix/divergent",
        seed,
        m: 2049,
        n: 4096,
        queries: 1,
        k: Some(1024),
    };
    row.measure(
        "bounded",
        || {
            black_box(&prepared)
                .distance_at_most(black_box(&reversed), 1024)
                .unwrap()
        },
        |d| print!("{d:?}\t-"),
    );
    for m in [32, 512] {
        let t = &dna[..4096];
        q.clear();
        q.extend_from_slice(&t[1024..1024 + m]);
        for b in q.iter_mut().step_by(32) {
            *b = b'N';
        }
        let row = Row {
            name: "infix",
            seed,
            m,
            n: t.len(),
            queries: 1,
            k: None,
        };
        let d = row.score("one-shot", || {
            infix_distance(black_box(&q), black_box(t)).unwrap()
        });
        let p = row.setup(|| InfixQuery::new(black_box(&q)).unwrap());
        let prepared = row.score("prepared", || black_box(&p).distance(black_box(t)).unwrap());
        assert_eq!(prepared, d);
    }
}

#[derive(Clone, Copy)]
enum Pattern {
    Miss,
    Sparse,
    Dense,
    Custom,
    Edge,
    Stop,
}

fn batch(seed: u32, m: usize, count: usize, n: usize, pattern: Pattern) {
    use Pattern::*;
    let mut data = dna_reference(m * count, seed.wrapping_mul(0x84c9_62b5));
    let mut t = dna_reference(n, seed.wrapping_mul(0xcf2b_513d));
    let (name, k) = match pattern {
        Miss => {
            // Every query contains an absent byte; the target remains DNA.
            for q in data.chunks_exact_mut(m) {
                q[m / 2] = b'X';
            }
            ("batch/miss", 0)
        }
        Sparse | Custom => {
            let span = &mut t[n / 2..n / 2 + m];
            span.copy_from_slice(&data[..m]);
            if matches!(pattern, Custom) {
                data[..2].copy_from_slice(b"AC");
                span[..2].fill(b'N');
                ("batch/custom", 1)
            } else {
                ("batch/sparse", 1)
            }
        }
        Dense => {
            let b = t[0];
            data.fill(b);
            t.fill(b);
            ("batch/dense-duplicates", 1)
        }
        Edge => {
            // Put a suffix of query zero and a prefix of the last query at
            // the two edges. n <= m so both searches see the whole target.
            t.copy_from_slice(&data[m - n..m]);
            data[(count - 1) * m..][..n].copy_from_slice(&t);
            ("batch/edge", m / 4 + 1)
        }
        Stop => {
            t[..m].copy_from_slice(&data[..m]);
            ("batch/early", 0)
        }
    };
    let queries: Vec<_> = data.chunks_exact(m).collect();
    let row = Row {
        name,
        seed,
        m,
        n,
        queries: count,
        k: Some(k),
    };
    let pairs = [EqualityPair::new(b'A', b'N'), EqualityPair::new(b'N', b'C')];
    let prepared = if matches!(pattern, Custom) {
        row.setup(|| {
            ShortInfixBatch::with_equalities(black_box(&queries), black_box(&pairs)).unwrap()
        })
    } else {
        row.setup(|| ShortInfixBatch::new(black_box(&queries)).unwrap())
    };
    let edge = ShortOverhang::new(m, 0.25, None).unwrap();
    let ops: &[BatchOp<'_>] = match pattern {
        Edge => &[BatchOp::Prefix(&edge), BatchOp::Suffix(&edge)],
        _ => &[BatchOp::Infix],
    };
    let infix = if matches!(pattern, Stop) {
        "break"
    } else {
        "scan"
    };
    for &op in ops {
        row.measure(
            op.label(infix),
            || {
                let batch = black_box(&prepared);
                let t = black_box(t.as_slice());
                let (mut hits, mut checksum) = (0usize, 0u64);
                let visit = |i: usize, end: usize, score: usize| {
                    // Pack the three arguments (scores <=64, ends <2^32).
                    // Summation allows interleaving different queries' ends.
                    let x = ((i as u64) << 40) | ((end as u64) << 8) | score as u64;
                    let mixed = x.wrapping_mul(0x9e37_79b9_7f4a_7c15);
                    checksum = checksum.wrapping_add(mixed ^ (mixed >> 32));
                    hits += 1;
                    if matches!(pattern, Stop) {
                        Break(())
                    } else {
                        Continue(())
                    }
                };
                let flow = op.run(batch, t, k, visit);
                (hits, checksum, flow.unwrap().is_break())
            },
            |&(hits, checksum, stopped)| {
                assert_eq!(stopped, matches!(pattern, Stop));
                match pattern {
                    Miss => assert_eq!(hits, 0),
                    Stop => assert_eq!(hits, 1),
                    Dense => assert_eq!(hits, count * (n - m + 2)),
                    _ => assert_ne!(hits, 0),
                }
                print!("{hits}\t{checksum:016x}");
            },
        );
    }
}

pub(super) fn run(columns: &str, smoke: bool) {
    use Pattern::*;
    print!("case\tseed\tm\tn\tqueries\tk\td_or_hits\thit_checksum\t{columns}");
    #[cfg(not(any(edlib_heap, edlib_counters)))]
    print!(
        "\tns_per_alignment\talignments_per_s\ttarget_B_per_s\tlane_target_B_per_s\tlogical_byte_pairs_per_s"
    );
    println!();
    for seed in [2, 6] {
        singles(seed, smoke);
        for m in [32, 64] {
            let lanes = if m == 32 { 16 } else { 8 };
            batch(seed, m, lanes, 4096, Sparse);
            batch(seed, m, lanes, 256, Dense);
            batch(seed, m, lanes, 4096, Stop);
            batch(seed, m, lanes, m, Edge);
            batch(seed, m, 3, m / 2, Edge);
            batch(seed, m, lanes, 100_000, Miss);
            batch(seed, m, lanes + 1, 4096, Custom);
            if !smoke {
                for count in [1, 2, 3, 4, 8, lanes + 1] {
                    if count != lanes {
                        batch(seed, m, count, 4096, Sparse);
                    }
                }
            }
        }
        if !smoke {
            for (m, count, n, kind) in [
                (4, 16, 16, Miss),
                (8, 32, 256, Miss),
                (8, 64, 4096, Miss),
                (8, 65, 8, Edge),
                (16, 33, 16, Edge),
                (16, 32, 256, Dense),
                (12, 64, 4096, Sparse),
                (16, 128, 4096, Custom),
                (20, 256, 1024, Sparse),
                (24, 1024, 256, Miss),
                (31, 16, 1024, Sparse),
                (33, 8, 1024, Sparse),
                (48, 32, 4096, Custom),
                (63, 64, 4096, Miss),
            ] {
                batch(seed, m, count, n, kind);
            }
        }
    }
}
