// All three engines see the same target prefixes in the same order. Only
// the two incremental engines can reuse work between successive endpoints.
use super::{DNA, dna_reference, mixed_query, next_random};
use rust_edlib::{IncrementalGlobal, IncrementalGlobalState, distance};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::hint::black_box;

trait Profile {
    const NAME: &'static str;
    fn prepare(queries: &[&[u8]]) -> Self;
    fn cursor(&self) -> impl Cursor;
}

trait Cursor: Clone {
    fn step(&mut self, byte: u8);
    fn append(&mut self, bytes: &[u8]);
    fn scores(&self) -> &[usize];
}

impl Profile for IncrementalGlobal {
    const NAME: &'static str = "library";

    fn prepare(queries: &[&[u8]]) -> Self {
        Self::new(queries).unwrap()
    }

    fn cursor(&self) -> impl Cursor {
        self.start().unwrap()
    }
}

impl Cursor for IncrementalGlobalState<'_> {
    fn step(&mut self, byte: u8) {
        self.push(byte).unwrap();
    }

    fn append(&mut self, bytes: &[u8]) {
        self.extend(bytes).unwrap();
    }

    fn scores(&self) -> &[usize] {
        self.distances()
    }
}

// Independent scalar Myers baseline. Each alphabet row concatenates the
// queries, restarting at a word boundary. Row zero covers all absent bytes.
struct Scalar {
    offset: [usize; 256],
    masks: Vec<u64>,
    lengths: Vec<usize>,
    words: usize,
}

impl Profile for Scalar {
    const NAME: &'static str = "scalar";

    fn prepare(queries: &[&[u8]]) -> Self {
        let mut offset = [0; 256];
        let mut rows = 1;
        let mut words = 0;
        let mut lengths = Vec::with_capacity(queries.len());
        for &q in queries {
            lengths.push(q.len());
            words += q.len().div_ceil(64);
            for &b in q {
                let slot = &mut offset[b as usize];
                if *slot == 0 {
                    *slot = rows;
                    rows += 1;
                }
            }
        }
        for start in &mut offset {
            *start *= words;
        }
        let mut masks = vec![0; rows * words];
        let mut start = 0;
        for &q in queries {
            for (i, &b) in q.iter().enumerate() {
                masks[offset[b as usize] + start + i / 64] |= 1 << (i % 64);
            }
            start += q.len().div_ceil(64);
        }
        Self {
            offset,
            masks,
            lengths,
            words,
        }
    }

    fn cursor(&self) -> impl Cursor {
        ScalarState {
            profile: self,
            vertical: vec![(u64::MAX, 0); self.words],
            scores: self.lengths.clone(),
        }
    }
}

struct ScalarState<'a> {
    profile: &'a Scalar,
    vertical: Vec<(u64, u64)>,
    scores: Vec<usize>,
}

impl Clone for ScalarState<'_> {
    fn clone(&self) -> Self {
        Self {
            profile: self.profile,
            vertical: self.vertical.clone(),
            scores: self.scores.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.profile = source.profile;
        self.vertical.clone_from(&source.vertical);
        self.scores.clone_from(&source.scores);
    }
}

impl Cursor for ScalarState<'_> {
    fn step(&mut self, byte: u8) {
        let mut masks = &self.profile.masks[self.profile.offset[byte as usize]..];
        let mut words = self.vertical.as_mut_slice();
        for (&len, score) in self.profile.lengths.iter().zip(&mut self.scores) {
            if len == 0 {
                *score += 1;
                continue;
            }
            let width = len.div_ceil(64);
            let (query, rest) = words.split_at_mut(width);
            words = rest;
            let (matches, rest) = masks.split_at(width);
            masks = rest;

            // The top row advances by +1. Each word passes its high
            // horizontal difference to the next word's low bit.
            let (mut ph, mut mh) = (1u64 << 63, 0u64);
            for ((pv, mv), &mask) in query.iter_mut().zip(matches) {
                let xv = mask | *mv;
                let eq = mask | (mh >> 63);
                let xh = ((eq & *pv).wrapping_add(*pv) ^ *pv) | eq;
                let plus = *mv | !(xh | *pv);
                let minus = *pv & xh;
                let p = (plus << 1) | (ph >> 63);
                let m = (minus << 1) | (mh >> 63);
                *pv = m | !(xv | p);
                *mv = p & xv;
                ph = plus;
                mh = minus;
            }
            let last = 1u64 << ((len - 1) % 64);
            *score += (ph & last != 0) as usize;
            *score -= (mh & last != 0) as usize;
        }
    }

    fn append(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.step(byte);
        }
    }

    fn scores(&self) -> &[usize] {
        &self.scores
    }
}

// Keep the TSV label, score reads, throughput and allocation contract together.
#[derive(Clone, Copy)]
enum Op {
    Prepare,
    Start,
    Push,
    Extend,
    Distances,
    Clone,
    CloneFrom,
    Linear,
    Branch,
}

enum Rate {
    PerCall,
    PerByte,
}

enum Heap {
    MayAllocate,
    NoAlloc,
}

impl Op {
    fn metrics(self, reads: usize) -> (&'static str, usize, Rate, Heap) {
        use Heap::*;
        use Rate::*;
        match self {
            Self::Prepare => ("prepare", 0, PerCall, MayAllocate),
            Self::Start => ("start", 0, PerCall, MayAllocate),
            Self::Push => ("push", 0, PerByte, NoAlloc),
            Self::Extend => ("extend", 0, PerByte, NoAlloc),
            Self::Distances => ("distances", 1, PerCall, NoAlloc),
            Self::Clone => ("clone", 0, PerCall, MayAllocate),
            Self::CloneFrom => ("clone_from", 0, PerCall, NoAlloc),
            Self::Linear => ("linear", reads, PerByte, MayAllocate),
            Self::Branch => ("branch", reads, PerByte, MayAllocate),
        }
    }
}

struct Row<'a> {
    name: &'a str,
    count: usize,
    min: usize,
    max: usize,
    query_bytes: usize,
    stream_bytes: usize,
    forks: usize,
    reads: usize,
    checksum: u64,
}

impl Row<'_> {
    fn prefix(&self, engine: &str, op: &str, reads: usize) {
        print!(
            "{}/{op}\t{engine}\t{}\t{}\t{}\t{}\t{}\t{}\t{reads}\t{:016x}",
            self.name,
            self.count,
            self.min,
            self.max,
            self.query_bytes,
            self.stream_bytes,
            self.forks,
            self.checksum
        );
    }

    #[cfg(not(edlib_heap))]
    fn time(&self, engine: &str, op: Op, (calls, ns): (usize, f64)) {
        let (label, reads, rate, _) = op.metrics(self.reads);
        self.prefix(engine, label, reads);
        print!("\t{calls}\t{ns:.2}");
        if matches!(rate, Rate::PerByte) {
            let per_byte = ns / self.stream_bytes as f64;
            println!(
                "\t{per_byte:.3}\t{:.1}",
                self.query_bytes as f64 * 1e9 / per_byte
            );
        } else {
            println!("\t-\t-");
        }
    }

    fn measure<R>(&self, engine: &str, op: Op, mut run: impl FnMut() -> R) -> R {
        #[cfg(edlib_heap)]
        let base = super::heap::begin();
        let first = black_box(run());
        #[cfg(edlib_heap)]
        {
            let (allocs, peak, live) = super::heap::end(base);
            let allocated = super::heap::allocated_bytes();
            let (label, reads, _, heap) = op.metrics(self.reads);
            if matches!(heap, Heap::NoAlloc) {
                assert_eq!(allocs, 0, "{}/{label} {engine}", self.name);
            }
            self.prefix(engine, label, reads);
            println!("\t{allocs}\t{peak}\t{live}\t{allocated}");
        }
        #[cfg(not(edlib_heap))]
        self.time(
            engine,
            op,
            super::sample(1, || {
                black_box(&run());
            }),
        );
        first
    }

    // Time a whole stream per clock interval, not a clock read per push.
    // Restore the empty state outside both the timer and the heap meter.
    fn scan<S: Cursor>(&self, engine: &str, op: Op, empty: &S, mut run: impl FnMut(&mut S)) -> S {
        let mut state = empty.clone();
        #[cfg(edlib_heap)]
        self.measure(engine, op, || run(black_box(&mut state)));
        #[cfg(not(edlib_heap))]
        {
            let sample = super::calibrate(1, |repeats| {
                let mut ns = 0;
                for _ in 0..repeats {
                    state.clone_from(empty);
                    let start = std::time::Instant::now();
                    run(black_box(&mut state));
                    black_box(&state);
                    ns += start.elapsed().as_nanos();
                }
                ns
            });
            self.time(engine, op, sample);
        }
        state
    }

    fn components<P: Profile>(&self, queries: &[&[u8]], target: &[u8], expected: &[usize]) {
        let name = P::NAME;
        let profile = self.measure(name, Op::Prepare, || P::prepare(black_box(queries)));
        let empty = self.measure(name, Op::Start, || black_box(&profile).cursor());
        assert!(
            empty
                .scores()
                .iter()
                .copied()
                .eq(queries.iter().map(|q| q.len()))
        );
        let pushed = self.scan(name, Op::Push, &empty, |s| {
            for &byte in black_box(target) {
                s.step(byte);
            }
        });
        assert_eq!(pushed.scores(), expected, "{}/push {name}", self.name);
        let extended = self.scan(name, Op::Extend, &empty, |s| s.append(black_box(target)));
        assert_eq!(extended.scores(), expected, "{}/extend {name}", self.name);
        let scores = self.measure(name, Op::Distances, || black_box(&extended).scores());
        assert_eq!(scores, expected);
        let copy = self.measure(name, Op::Clone, || black_box(&extended).clone());
        assert_eq!(copy.scores(), expected);
        let mut reused = empty;
        self.measure(name, Op::CloneFrom, || {
            reused.clone_from(black_box(&extended));
            black_box(&reused);
        });
        assert_eq!(reused.scores(), expected);
    }
}

#[derive(Hash)]
struct Plan<'a> {
    queries: &'a [&'a [u8]],
    target: &'a [u8],
    forks: &'a [Vec<u8>],
    stride: usize,
}

impl Plan<'_> {
    // A fork is a complete target prefix with an alternative last segment.
    // Score the alternative from a snapshot, then advance the original. For
    // pairwise distances the state is (), and the entire prefix is rescored.
    fn walk<S: Clone>(&self, mut trunk: S, mut visit: impl FnMut(&mut S, &[u8], usize)) {
        let mut advance = |s: &mut S, path: &[u8], mut start: usize| {
            while start < path.len() {
                let end = start + self.stride;
                visit(s, &path[..end], start);
                start = end;
            }
        };
        if self.forks.is_empty() {
            return advance(&mut trunk, self.target, 0);
        }
        let mut child = trunk.clone();
        let mut start = 0;
        for path in self.forks {
            if start != 0 {
                child.clone_from(&trunk);
            }
            advance(&mut child, path, start);
            advance(&mut trunk, &self.target[..path.len()], start);
            start = path.len();
        }
    }

    fn pairwise(&self, mut emit: impl FnMut(usize)) {
        self.walk((), |_, prefix, _| {
            for &q in self.queries {
                emit(distance(q, prefix).unwrap());
            }
        });
    }

    fn incremental<P: Profile>(&self, mut emit: impl FnMut(&[usize])) {
        let profile = P::prepare(self.queries);
        self.walk(profile.cursor(), |s, prefix, start| {
            if self.stride == 1 {
                s.step(prefix[start]);
            } else {
                s.append(&prefix[start..]);
            }
            emit(s.scores());
        });
    }

    fn validate<P: Profile>(&self, row: &Row, op: Op, expected: &[usize]) {
        let (label, ..) = op.metrics(row.reads);
        if row.reads == 1 {
            let profile = P::prepare(self.queries);
            let mut cursor = profile.cursor();
            for &byte in self.target {
                cursor.step(byte);
            }
            assert_eq!(cursor.scores(), expected, "{}/push {}", row.name, P::NAME);
        }
        let mut endpoints = expected.chunks_exact(row.count);
        self.incremental::<P>(|scores| {
            assert_eq!(
                Some(scores),
                endpoints.next(),
                "{}/{label} {}",
                row.name,
                P::NAME
            );
        });
        assert!(endpoints.next().is_none());
    }

    fn compare<P: Profile>(&self, row: &Row, op: Op, expected: &[usize]) {
        if row.reads == 1 {
            row.components::<P>(self.queries, self.target, expected);
        }
        row.measure(P::NAME, op, || {
            black_box(self).incremental::<P>(|scores| {
                black_box(scores);
            });
        });
    }

    fn run(&self, name: &str) {
        let (op, stream_bytes) = if self.forks.is_empty() {
            (Op::Linear, self.target.len())
        } else {
            (Op::Branch, 2 * self.target.len())
        };
        let reads = stream_bytes / self.stride;
        let count = self.queries.len();
        let mut expected = Vec::with_capacity(count * reads);
        self.pairwise(|score| expected.push(score));
        assert_eq!(expected.len(), count * reads);
        let mut hash = DefaultHasher::new();
        self.hash(&mut hash);
        expected.hash(&mut hash);
        let lengths = self.queries.iter().map(|q| q.len());
        let row = Row {
            name,
            count,
            min: lengths.clone().min().unwrap(),
            max: lengths.clone().max().unwrap(),
            query_bytes: lengths.sum(),
            stream_bytes,
            forks: self.forks.len(),
            reads,
            checksum: hash.finish(),
        };
        self.validate::<Scalar>(&row, op, &expected);
        self.validate::<IncrementalGlobal>(&row, op, &expected);
        row.measure("distance", op, || {
            black_box(self).pairwise(|score| {
                black_box(score);
            });
        });
        self.compare::<Scalar>(&row, op, &expected);
        self.compare::<IncrementalGlobal>(&row, op, &expected);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    Similar,
    Staggered,
    Variable,
    Divergent,
    Repeat,
    Interrupted,
    Binary,
    // This many queries embed in the target and only gain gaps from then on.
    Settled(usize),
}

fn binary(n: usize, mut seed: u32) -> Vec<u8> {
    (0..n)
        .map(|_| (next_random(&mut seed) >> 24) as u8)
        .collect()
}

fn periodic(n: usize, phase: usize) -> Vec<u8> {
    let motif = b"ACGTTGC";
    (0..n).map(|i| motif[(i + phase) % motif.len()]).collect()
}

impl Pattern {
    fn data(self, m: usize, count: usize, n: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
        use Pattern::*;
        // Staggering keeps both the total query bytes and the target fixed.
        let delta = if self == Staggered {
            m / (2 * count)
        } else {
            0
        };
        let seed = 0x937a_245b;
        let mut target = match self {
            Repeat | Interrupted | Settled(_) => periodic(n, 0),
            Binary => binary(n, seed),
            Divergent => dna_reference(n, seed),
            _ => dna_reference(n.max(m + (count - 1) * delta), seed),
        };
        if self == Interrupted {
            for byte in target.iter_mut().skip(13).step_by(37) {
                *byte = b'N';
            }
        }
        let mut data = Vec::with_capacity(count);
        for i in 0..count {
            let mut seed = (1 + i as u32).wrapping_mul(0x84c9_62b5);
            let q = match self {
                Similar | Staggered | Variable => {
                    let len = m + (2 * i + 1) * delta - count * delta;
                    let mut q = Vec::with_capacity(len + 64);
                    let rate = if self == Variable { 5_000 } else { 50_000 };
                    mixed_query(&mut q, &target[..len], seed, [rate; 4]);
                    if self != Variable {
                        q.resize_with(len, || DNA[(next_random(&mut seed) >> 30) as usize]);
                    }
                    q
                }
                Divergent => dna_reference(m, seed),
                Binary => binary(m, seed),
                // Spread the settled queries over the groups. The others end
                // in a byte that the target never supplies.
                Settled(k) => {
                    let mut q = target[..m].to_vec();
                    if (i + 1) * k / count == i * k / count {
                        q[m - 1] = b'N';
                    }
                    q
                }
                Repeat | Interrupted => {
                    let mut q = periodic(m, i);
                    if self == Interrupted {
                        for byte in q.iter_mut().skip(i).step_by(29) {
                            *byte = b'X';
                        }
                    }
                    q
                }
            };
            data.push(q);
        }
        target.truncate(n);
        (data, target)
    }
}

pub(super) fn run(columns: &str, smoke: bool, filter: &str) {
    use Pattern::*;
    print!(
        "case\tengine\tqueries\tmin_query_B\tmax_query_B\tquery_B\tstream_B\tforks\treads\tchecksum\t{columns}"
    );
    #[cfg(edlib_heap)]
    println!("\tallocated_bytes_per_call");
    #[cfg(not(edlib_heap))]
    println!("\tns_per_target_B\tlogical_query_B_per_s");

    let case = |pattern, m, count, n, linear: &[usize], branch: &[usize]| {
        let label = match pattern {
            Similar => "similar",
            Staggered => "staggered",
            Variable => "variable",
            Divergent => "divergent",
            Repeat => "repeat",
            Interrupted => "interrupted",
            Binary => "binary",
            Settled(k) => &format!("settled-{k}"),
        };
        let name = format!("{label}-{m}x{count}");
        if !name.contains(filter) {
            return;
        }
        let (data, target) = pattern.data(m, count, n);
        let queries: Vec<_> = data.iter().map(Vec::as_slice).collect();
        let run = |forks: &[Vec<u8>], stride| {
            Plan {
                queries: &queries,
                target: &target,
                forks,
                stride,
            }
            .run(&name);
        };
        // One terminal read also supplies the oracle for all component rows.
        run(&[], n);
        for &reads in linear {
            run(&[], n / reads);
        }
        if !branch.is_empty() {
            let width = n / 8;
            let forks: Vec<_> = (1..=8)
                .map(|i| {
                    let mut path = target[..i * width].to_vec();
                    for byte in path[(i - 1) * width..].iter_mut().step_by(7) {
                        *byte = if *byte == b'A' { b'C' } else { b'A' };
                    }
                    path
                })
                .collect();
            for &reads in branch {
                run(&forks, 2 * n / reads);
            }
        }
    };

    // Include all prefixes on a short stream. Use bounded read counts for
    // long streams so the independent-distance control remains practical.
    case(Similar, 64, 4, 64, &[64], &[16, 128]);
    let linear: &[usize] = if smoke { &[4] } else { &[2, 4, 16, 64] };
    let branch: &[usize] = if smoke { &[] } else { &[16, 64] };
    for pattern in [Similar, Staggered] {
        case(pattern, 2048, 8, 2048, linear, branch);
    }
    if smoke {
        return;
    }
    case(Similar, 16, 1, 256, &[], &[]);
    case(Divergent, 63, 2, 256, &[], &[]);
    case(Divergent, 2048, 8, 2048, &[4], &[]);
    case(Variable, 4096, 10, 1024, &[], &[16]);
    case(Similar, 2048, 32, 2048, &[], &[16]);
    for pattern in [Repeat, Interrupted] {
        case(pattern, 127, 16, 128, &[16], &[]);
    }
    case(Staggered, 1024, 30, 1024, &[], &[]);
    case(Binary, 256, 32, 256, &[], &[]);
    case(Variable, 129, 64, 128, &[], &[]);
    case(Similar, 32, 128, 128, &[], &[]);
    // Pushes, 32-byte and whole extensions, mostly past the settling point.
    for (m, count) in [(32, 128), (129, 32)] {
        for settled in [1, count / 2, count * 3 / 4, count - 1, count] {
            case(Settled(settled), m, count, 512, &[16], &[]);
        }
    }
    case(Similar, 10_000, 1, 1024, &[], &[]);
    case(Similar, 10_000, 4, 1024, &[], &[]);
}
