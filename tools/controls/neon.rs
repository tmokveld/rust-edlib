// The native ARM panel and the cross-architecture search panel share the
// same prepared scans, visitors, setup measurements and validation.
use super::{DNA, batch_op::BatchOp, dna_reference, mixed_query, next_random, replay, staggered};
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
}

impl Row {
    // Retain the first result for validation or subsequent prepared scans.
    // Only repeated calls and their destructors are inside the timed region.
    fn measure<R>(
        &self,
        api: &str,
        limit: Option<usize>,
        mut call: impl FnMut() -> R,
        report: impl FnOnce(&R),
    ) -> R {
        #[cfg(edlib_heap)]
        let base = super::heap::begin();
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        let first = black_box(call());
        #[cfg(edlib_heap)]
        let (allocs, peak, retained) = super::heap::end(base);
        #[cfg(edlib_counters)]
        let work = super::work();
        print!("{}/{api}\t{}\t{}\t{}", self.name, self.seed, self.m, self.n);
        super::print_queries_and_limit(self.queries, limit);
        print!("\t");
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
        self.measure("setup", None, call, |_| print!("-\t-"))
    }

    fn score(&self, api: &str, call: impl Fn() -> usize) -> usize {
        self.measure(api, None, call, |d| print!("{d}\t-"))
    }
}

fn global(seed: u32, name: &'static str, q: &[u8], t: &[u8], trace: bool) {
    let row = Row {
        name,
        seed,
        m: q.len(),
        n: t.len(),
        queries: 1,
    };
    let d = row.score("score", || distance(black_box(q), black_box(t)).unwrap());
    if trace {
        let config = AlignConfig {
            task: AlignmentTask::Path,
            ..Default::default()
        };
        row.measure(
            "trace",
            None,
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

fn singles(seed: u32, smoke: bool, dna: &[u8]) {
    let mut state = seed.wrapping_mul(0x84c9_62b5);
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
}

fn infix(seed: u32, smoke: bool, t: &[u8], filter: &str) {
    if "infix/divergent".contains(filter) {
        let prepared = InfixQuery::new(&t[..2049]).unwrap();
        let reversed: Vec<_> = t.iter().rev().copied().collect();
        let row = Row {
            name: "infix/divergent",
            seed,
            m: 2049,
            n: t.len(),
            queries: 1,
        };
        let k = 1024;
        row.measure(
            "bounded",
            Some(k),
            || {
                black_box(&prepared)
                    .distance_at_most(black_box(&reversed), k)
                    .unwrap()
            },
            |d| print!("{d:?}\t-"),
        );
    }
    for m in [32, 512] {
        if !"infix".contains(filter) {
            break;
        }
        let mut q = t[1024..1024 + m].to_vec();
        for b in q.iter_mut().step_by(32) {
            *b = b'N';
        }
        let row = Row {
            name: "infix",
            seed,
            m,
            n: t.len(),
            queries: 1,
        };
        let d = row.score("one-shot", || {
            infix_distance(black_box(&q), black_box(t)).unwrap()
        });
        let p = row.setup(|| InfixQuery::new(black_box(&q)).unwrap());
        let prepared = row.score("prepared", || black_box(&p).distance(black_box(t)).unwrap());
        assert_eq!(prepared, d);
    }

    // The exact match at the last end exercises changing active widths in
    // the bounded score. Endpoint searches retain their original cutoff and
    // reuse the prepared scratch. Unknown symbols cannot match any query bit.
    let sparse = std::cell::OnceCell::new();
    for (name, m, k) in [
        ("infix/dense", 2048, 192),
        ("infix/dense", 2048, 448),
        ("infix/dense", 2048, 768),
        ("infix/dense", 2048, 1024),
        ("infix/partial", 2113, 1024),
        ("infix/sparse", 2113, 1024),
        ("infix/unknown", 2113, 1024),
        ("infix/partial", 3073, 2048),
        ("infix/sparse", 3073, 2048),
    ] {
        if !name.contains(filter) || (smoke && k != 1024) {
            continue;
        }
        let input = if name == "infix/sparse" {
            sparse
                .get_or_init(|| {
                    let mut state = seed;
                    (0..t.len())
                        .map(|_| ((next_random(&mut state) >> 16) % 97) as u8)
                        .collect::<Vec<_>>()
                })
                .as_slice()
        } else {
            t
        };
        let mut prepared = InfixQuery::new(&input[input.len() - m..]).unwrap();
        let unknown = name == "infix/unknown";
        let target = if unknown { &[255; 4096][..] } else { input };
        let row = Row {
            name,
            seed,
            m,
            n: target.len(),
            queries: 1,
        };
        row.measure(
            "bounded",
            Some(k),
            || {
                black_box(&prepared)
                    .distance_at_most(black_box(target), k)
                    .unwrap()
            },
            |d| {
                assert_eq!(*d, (!unknown).then_some(0));
                print!("{d:?}\t-");
            },
        );
        row.measure(
            "endpoints",
            Some(k),
            || {
                let (mut hits, mut checksum, mut last) = (0usize, 0u64, None);
                let completed = black_box(&mut prepared)
                    .endpoints_at_most(black_box(target), k, |end, d| {
                        hits += 1;
                        checksum = checksum.rotate_left(7) ^ ((end as u64) << 32 | d as u64);
                        last = Some((end, d));
                        Continue(())
                    })
                    .unwrap()
                    .is_continue();
                (hits, checksum, last, completed)
            },
            |&(hits, checksum, last, completed)| {
                assert!(completed);
                assert_eq!(last, (!unknown).then_some((target.len(), 0)));
                print!("{hits}\t{checksum:016x}");
            },
        );
    }
}

#[derive(Clone, Copy)]
enum Pattern {
    Miss,
    Sparse,
    Dense,
    Staggered,
    Custom,
    Edge,
    Stop,
}

fn batch(seed: u32, m: usize, count: usize, n: usize, pattern: Pattern, filter: &str) {
    use Pattern::*;
    let (name, k) = match pattern {
        Miss => ("batch/miss", 0),
        Sparse => ("batch/sparse", 1),
        Dense => ("batch/dense-duplicates", 1),
        Staggered => ("batch/staggered", 2),
        Custom => ("batch/custom", 1),
        Edge => ("batch/edge", m / 4 + 1),
        Stop => ("batch/early", 0),
    };
    if !name.contains(filter) {
        return;
    }
    let (mut data, mut t) = if matches!(pattern, Staggered) {
        (Vec::new(), dna_reference(n, seed))
    } else {
        (
            dna_reference(m * count, seed.wrapping_mul(0x84c9_62b5)),
            dna_reference(n, seed.wrapping_mul(0xcf2b_513d)),
        )
    };
    match pattern {
        Miss => {
            // Every query contains an absent byte; the target remains DNA.
            for q in data.chunks_exact_mut(m) {
                q[m / 2] = b'X';
            }
        }
        Sparse | Custom => {
            let span = &mut t[n / 2..n / 2 + m];
            span.copy_from_slice(&data[..m]);
            if matches!(pattern, Custom) {
                data[..2].copy_from_slice(b"AC");
                span[..2].fill(b'N');
            }
        }
        Dense => {
            let b = t[0];
            data.fill(b);
            t.fill(b);
        }
        Staggered => {}
        Edge => {
            // Put a suffix of query zero and a prefix of the last query at
            // the two edges. n <= m so both searches see the whole target.
            t.copy_from_slice(&data[m - n..m]);
            data[(count - 1) * m..][..n].copy_from_slice(&t);
        }
        Stop => {
            // A single possible report, including in the full validation scan.
            t[..m].copy_from_slice(&data[..m]);
            t[m..].fill(255);
            data[m..].fill(b'X');
        }
    }
    let queries = if matches!(pattern, Staggered) {
        staggered(&t, m, count)
    } else {
        data.chunks_exact(m).collect()
    };
    let row = Row {
        name,
        seed,
        m,
        n,
        queries: count,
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
        let expected = op.validate(&prepared, &queries, &t, k);
        row.measure(
            op.label(infix),
            Some(k),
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
                assert_eq!(hits, expected);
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

pub(super) fn run(columns: &str, smoke: bool, globals: bool, filter: &str) {
    use Pattern::*;
    print!("case\tseed\tm\tn\tqueries\tk\td_or_hits\thit_checksum\t{columns}");
    #[cfg(not(any(edlib_heap, edlib_counters)))]
    print!(
        "\tns_per_alignment\talignments_per_s\ttarget_B_per_s\tlane_target_B_per_s\tlogical_byte_pairs_per_s"
    );
    println!();
    for seed in [2u32, 6] {
        let len = if globals && !smoke { 1_000_000 } else { 4096 };
        let dna = dna_reference(len, seed.wrapping_mul(0x84c9_62b5));
        if globals {
            singles(seed, smoke, &dna);
        }
        infix(seed, smoke, &dna[..4096], filter);
        let scan = |m, count, n, kind| batch(seed, m, count, n, kind, filter);
        scan(32, 16, 128, Staggered);
        scan(16, 128, 4096, Custom);
        for m in [8, 16, 32, 64] {
            let lanes = 512 / m;
            scan(m, lanes, 4096, Sparse);
            scan(m, lanes, 256, Dense);
            scan(m, lanes, 4096, Stop);
            scan(m, lanes, m, Edge);
            scan(m, 3, m / 2, Edge);
            scan(m, lanes, if m < 32 { 4096 } else { 100_000 }, Miss);
            scan(m, lanes + 1, 4096, Custom);
            if !smoke {
                for count in [1, 2, 3, 4, 8, lanes + 1] {
                    if count != lanes {
                        scan(m, count, 4096, Sparse);
                    }
                }
            }
        }
        if !smoke {
            for (m, count, n, kind) in [
                (4, 16, 16, Miss),
                (8, 32, 256, Miss),
                (8, 65, 8, Edge),
                (16, 33, 16, Edge),
                (12, 64, 4096, Sparse),
                (20, 256, 1024, Sparse),
                (24, 1024, 256, Miss),
                (31, 16, 1024, Sparse),
                (33, 8, 1024, Sparse),
                (48, 32, 4096, Custom),
                (63, 64, 4096, Miss),
            ] {
                scan(m, count, n, kind);
            }
        }
    }
}
