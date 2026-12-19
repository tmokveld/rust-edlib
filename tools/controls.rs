// Build with tools/controls.sh. Only the optional work-count build needs a
// library hook; timing and heap builds consume the ordinary public API.
use rust_edlib::{
    AlignConfig,
    AlignmentMode::{self, Global, Infix},
    AlignmentTask::{self, Distance, Locations, Path},
    EditOperation, EqualityPair, align, align_runs, distance, distance_at_most, distance_with_hint,
    infix_distance, infix_distance_at_most, infix_locate, infix_locate_at_most, prefix_distance,
    prefix_locate, suffix_distance,
};
use std::hash::{DefaultHasher, Hash, Hasher};

// Compile newer APIs only for panels that use them.
#[cfg(any(edlib_neon_panel, edlib_simd))]
mod batch_op;
#[cfg(edlib_incremental)]
#[path = "controls/incremental.rs"]
mod incremental;
#[cfg(any(edlib_neon_panel, edlib_simd))]
#[path = "controls/neon.rs"]
mod neon;
#[cfg(edlib_schedule_panel)]
#[path = "controls/schedule.rs"]
mod schedule;

#[cfg(edlib_heap)]
mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[global_allocator]
    static ALLOCATOR: Meter = Meter;
    struct Meter;
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    #[cfg(edlib_incremental)]
    static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

    fn record(p: *mut u8, size: usize) -> *mut u8 {
        if !p.is_null() {
            CALLS.fetch_add(1, Relaxed);
            #[cfg(edlib_incremental)]
            ALLOCATED.fetch_add(size, Relaxed);
            PEAK.fetch_max(LIVE.fetch_add(size, Relaxed) + size, Relaxed);
        }
        p
    }

    // SAFETY: forward every pointer, layout and size unchanged to System.
    // Accounting uses only atomics and never dereferences the returned storage.
    unsafe impl GlobalAlloc for Meter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record(unsafe { System.alloc(layout) }, layout.size())
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record(unsafe { System.alloc_zeroed(layout) }, layout.size())
        }
        unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
            unsafe { System.dealloc(p, layout) };
            LIVE.fetch_sub(layout.size(), Relaxed);
        }
        unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            let new = unsafe { System.realloc(p, layout, size) };
            if !new.is_null() {
                LIVE.fetch_sub(layout.size(), Relaxed);
            }
            record(new, size)
        }
    }

    // Single-threaded driver: exclude fixtures, prior calls and validation.
    pub fn begin() -> usize {
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        CALLS.store(0, Relaxed);
        #[cfg(edlib_incremental)]
        ALLOCATED.store(0, Relaxed);
        base
    }

    #[cfg(edlib_incremental)]
    pub fn allocated_bytes() -> usize {
        ALLOCATED.load(Relaxed)
    }

    pub fn end(base: usize) -> (usize, usize, usize) {
        (
            CALLS.load(Relaxed),
            PEAK.load(Relaxed) - base,
            LIVE.load(Relaxed) - base,
        )
    }
}

#[cfg(not(any(edlib_heap, edlib_counters)))]
fn sample(calls_per_repeat: usize, mut run: impl FnMut()) -> (usize, f64) {
    calibrate(calls_per_repeat, |repeats| {
        let start = std::time::Instant::now();
        for _ in 0..repeats {
            run();
        }
        start.elapsed().as_nanos()
    })
}

#[cfg(not(any(edlib_heap, edlib_counters)))]
fn calibrate(calls_per_repeat: usize, mut batch: impl FnMut(usize) -> u128) -> (usize, f64) {
    let mut repeats = 1;
    while batch(repeats) < 1_000_000 {
        repeats *= 2;
    }
    let mut samples = [0; 5];
    for ns in &mut samples {
        *ns = batch(repeats);
    }
    samples.sort_unstable();
    let calls = repeats * calls_per_repeat;
    (calls, samples[2] as f64 / calls as f64)
}

#[cfg(edlib_counters)]
use rust_edlib::counters::{Counts as Work, snapshot as work};

// Keep the header, accumulation and historical placeholders in the same
// order, including when a source has only a subset of the optional hooks.
#[cfg(edlib_counters)]
macro_rules! work_columns {
    ($($field:ident $(: $available:ident)?),+ $(,)?) => {
        const WORK_COLUMNS: &str = concat!($(stringify!($field), "\t",)+ "passes\tmean_words");

        fn add_work(total: &mut Work, next: Work) {
            $(
                $(#[cfg($available)])?
                { total.$field += next.$field; }
            )+
        }

        fn print_counts(total: &Work) {
            $(
                $(#[cfg($available)])?
                print!("\t{}", total.$field);
                $(#[cfg(not($available))] print!("\t-");)?
            )+
        }
    };
}

#[cfg(edlib_counters)]
work_columns! {
    profiles, attempts, columns, words, reverse_searches, trace_bytes,
    checkpoint_bytes, checkpoints, certified_cuts, recomputed_columns,
    start_probes: edlib_start_counters,
    start_bytes: edlib_start_counters,
    start_mask_words: edlib_start_counters,
    start_reuses: edlib_start_counters,
    start_uniform: edlib_start_counters,
    exact_continuations: edlib_exact_counters,
    exact_windows: edlib_exact_counters,
    exact_verify_bytes: edlib_exact_counters,
    exact_fallbacks: edlib_exact_counters,
    direct_tracebacks: edlib_direct_counters,
    direct_bytes: edlib_direct_counters,
    forward_columns: edlib_phase_counters,
    forward_words: edlib_phase_counters,
    reverse_columns: edlib_phase_counters,
    reverse_words: edlib_phase_counters,
    replay_words: edlib_phase_counters,
    splits: edlib_phase_counters,
    split_columns: edlib_phase_counters,
    split_words: edlib_phase_counters,
    checkpoint_writes: edlib_phase_counters,
    checkpoint_write_bytes: edlib_phase_counters,
}

#[cfg(edlib_counters)]
fn print_work(totals: Work, #[cfg(edlib_schedule)] passes: Vec<(usize, bool, u64)>) {
    print_counts(&totals);
    print!("\t");
    #[cfg(edlib_schedule)]
    for (i, (k, hit, words)) in passes.into_iter().enumerate() {
        if i != 0 {
            print!(",");
        }
        print!("{k}{}{words}", if hit { '+' } else { '-' });
    }
    let Work { columns, words, .. } = totals;
    if columns == 0 {
        println!("\t-");
    } else {
        println!("\t{:.4}", words as f64 / columns as f64);
    }
}

fn print_queries_and_limit(queries: usize, limit: Option<usize>) {
    match limit {
        Some(k) => print!("\t{queries}\t{k}"),
        None => print!("\t{queries}\t-"),
    }
}

struct Case<'a> {
    name: &'a str,
    q: &'a [u8],
    targets: &'a [&'a [u8]],
    d: usize,
}

impl Case<'_> {
    fn measure<R>(
        &self,
        api: &str,
        limit: Option<usize>,
        run: impl Fn(&[u8], &[u8]) -> R,
        check: impl Fn(R, &[u8], &mut DefaultHasher) -> (Option<usize>, usize),
    ) {
        self.batch(api, limit, 1, |_| (), |_, q, t| run(q, t), check)
    }

    fn batch<'a, P, R>(
        &'a self,
        api: &str,
        limit: Option<usize>,
        queries: usize,
        prepare: impl Fn(&'a [u8]) -> P,
        run: impl Fn(&P, &[u8], &[u8]) -> R,
        check: impl Fn(R, &[u8], &mut DefaultHasher) -> (Option<usize>, usize),
    ) {
        let expected = limit.is_none_or(|k| self.d <= k).then_some(self.d);
        let mut hash = DefaultHasher::new();
        let mut spans = 0;
        #[cfg(edlib_heap)]
        let base = heap::begin();
        #[cfg(edlib_counters)]
        rust_edlib::counters::reset();
        let state = prepare(self.q);
        #[cfg(edlib_heap)]
        let (mut calls, mut peak, setup_bytes) = heap::end(base);
        #[cfg(edlib_heap)]
        let mut retained = 0;
        #[cfg(edlib_counters)]
        let mut totals = work();
        #[cfg(edlib_schedule)]
        let mut passes = Vec::new();
        for &t in self.targets {
            #[cfg(edlib_heap)]
            let base = heap::begin();
            #[cfg(edlib_counters)]
            rust_edlib::counters::reset();
            let result = run(&state, self.q, t);
            #[cfg(edlib_heap)]
            {
                let (allocs, high, live) = heap::end(base);
                calls += allocs;
                peak = peak.max(setup_bytes + high);
                retained += live;
            }
            #[cfg(edlib_counters)]
            {
                #[cfg(edlib_schedule)]
                passes.extend(rust_edlib::counters::take_passes());
                add_work(&mut totals, work());
            }
            let (score, reported) = check(result, t, &mut hash);
            assert_eq!(score, expected, "{}/{api}", self.name);
            score.hash(&mut hash);
            spans += reported;
        }
        drop(state);
        let n = self.targets.len();
        let status = if expected.is_some() { "hit" } else { "miss" };
        print!(
            "{}/{api}\t{}\t{}\t{n}\t{}\t{status}\t{spans}\t{:016x}",
            self.name,
            self.q.len(),
            self.targets[0].len(),
            self.d,
            hash.finish()
        );
        print_queries_and_limit(queries, limit);
        #[cfg(edlib_heap)]
        println!(
            "\t{:.2}\t{peak}\t{:.2}",
            calls as f64 / n as f64,
            retained as f64 / n as f64
        );
        #[cfg(edlib_counters)]
        print_work(
            totals,
            #[cfg(edlib_schedule)]
            passes,
        );
        #[cfg(not(any(edlib_heap, edlib_counters)))]
        {
            use std::hint::black_box;
            let (calls, ns) = sample(n, || {
                let state = prepare(black_box(self.q));
                for &t in self.targets {
                    let _ = black_box(run(&state, black_box(self.q), black_box(t)));
                }
            });
            println!("\t{calls}\t{ns:.1}");
        }
    }

    fn score(&self, api: &str, run: impl Fn(&[u8], &[u8]) -> usize) {
        self.measure(api, None, run, |d, _, _| (Some(d), 0));
    }

    fn bounded(&self, api: &str, k: usize) {
        self.measure(
            api,
            Some(k),
            |q, t| distance_at_most(q, t, k).unwrap(),
            |d, _, _| (d, 0),
        );
    }

    fn locate(&self) {
        self.measure(
            "locate",
            None,
            |q, t| infix_locate(q, t).unwrap(),
            |hit, t, hash| {
                assert_eq!(distance(self.q, &t[hit.target.clone()]).unwrap(), hit.score);
                hit.target.hash(hash);
                (Some(hit.score), 1)
            },
        );
    }

    // These fixtures have consecutive optimal ends. In the homopolymer cases
    // the earliest optimal start consumes up to one query length of target.
    fn alignment(
        &self,
        mode: AlignmentMode,
        task: AlignmentTask,
        first: usize,
        limit: Option<usize>,
    ) {
        let config = AlignConfig {
            mode,
            task,
            max_distance: limit,
            ..Default::default()
        };
        let name = match (task, limit) {
            (Distance, _) => "ends",
            (Locations, _) => "locations",
            (Path, None) => "path",
            (Path, Some(usize::MAX)) => "path/k=max",
            (Path, Some(k)) if k == self.d => "path/k=d",
            (Path, Some(k)) if k > self.d => "path/k>d",
            (Path, Some(k)) if k + 1 == self.d => "path/k=d-1",
            (Path, Some(_)) => "path/tight-miss",
        };
        self.measure(
            name,
            limit,
            |q, t| align(q, t, &config).unwrap(),
            |a, t, hash| {
                let score = a.edit_distance();
                a.end_locations().hash(hash);
                a.start_locations().hash(hash);
                if let Some(d) = score {
                    assert!(a.end_offsets().eq(first..=t.len()));
                    if task == Distance {
                        assert!(a.start_locations().is_none());
                    } else {
                        assert!(a.start_locations().unwrap().iter().copied().eq(
                            (first..=t.len()).map(|end| if mode == Global {
                                0
                            } else {
                                end.saturating_sub(self.q.len())
                            })
                        ));
                    }
                    if task == Path {
                        let span = a.locations().unwrap().next().unwrap();
                        replay(self.q, &t[span], d, a.path().unwrap().iter().copied(), hash);
                    }
                } else {
                    assert!(a.end_locations().is_empty() && a.start_locations().is_none());
                }
                assert_eq!(a.path().is_some(), score.is_some() && task == Path);
                (score, a.end_locations().len())
            },
        );
    }

    fn runs(&self, mode: AlignmentMode) {
        self.measure(
            "runs",
            None,
            |q, t| align_runs(q, t, mode, None, &[]).unwrap().unwrap(),
            |a, t, hash| {
                if mode == Global {
                    assert_eq!(a.target, 0..t.len());
                }
                a.target.hash(hash);
                assert!(a.runs.windows(2).all(|w| w[0].op != w[1].op));
                let ops = a.runs.iter().flat_map(|r| {
                    assert!(r.len > 0);
                    std::iter::repeat_n(r.op, r.len)
                });
                replay(self.q, &t[a.target], a.score, ops, hash);
                (Some(a.score), 1)
            },
        );
    }
}

fn replay(
    q: &[u8],
    t: &[u8],
    d: usize,
    ops: impl Iterator<Item = EditOperation>,
    hash: &mut DefaultHasher,
) {
    use EditOperation::*;
    let (mut i, mut j, mut cost) = (0, 0, 0);
    for op in ops {
        (op as u8).hash(hash);
        if matches!(op, Match | Mismatch) {
            assert_eq!(q[i] == t[j], op == Match);
        }
        i += usize::from(op != Delete);
        j += usize::from(op != Insert);
        cost += usize::from(op != Match);
    }
    assert_eq!((i, j, cost), (q.len(), t.len(), d));
}

fn global(q: &[u8]) {
    let n = q.len();
    let mut shared = q.to_vec();
    let mut disjoint = q.to_vec();
    // Include both ends so trimming cannot shrink the multiword core. The
    // first two shared edits are A -> C and C -> G; T is absent from q.
    for i in (0..n).step_by(16) {
        shared[i] = match q[i] {
            b'A' => b'C',
            b'C' => b'G',
            _ => b'A',
        };
        disjoint[i] = b'T';
    }
    let cert = Case {
        name: "disjoint",
        q,
        targets: &[&disjoint],
        d: n.div_ceil(16),
    };
    cert.score("score", |q, t| distance(q, t).unwrap());
    cert.alignment(Global, Distance, n, None);
    let d = distance(q, &shared).unwrap(); // realized, not planted
    assert!(d > 55 && 2 * d < n);
    let case = Case {
        name: "shared",
        q,
        targets: &[&shared],
        d,
    };
    case.score("score", |q, t| distance(q, t).unwrap());
    for (api, k) in [
        ("k=0", 0),
        ("k=d-1", d - 1),
        ("k=d", d),
        ("k=d+1", d + 1),
        ("k=2d", 2 * d),
        ("k=n/2", n / 2),
        ("k=n", n),
        ("k=max", usize::MAX),
    ] {
        case.bounded(api, k);
    }
    for (api, hint) in [
        ("hint=0", 0),
        ("hint=d/4", d / 4),
        ("hint=d", d),
        ("hint=n/2", n / 2),
        ("hint=max", usize::MAX),
    ] {
        case.score(api, |q, t| distance_with_hint(q, t, hint).unwrap());
    }
    case.alignment(Global, Distance, n, None);
    case.alignment(Global, Path, n, Some(d - 1));
    case.alignment(Global, Path, n, None);
    case.runs(Global);
    // Paired indels interleaved with shared-alphabet substitutions. Repeated
    // bytes can make the planted script suboptimal, so record the actual d.
    let mut mixed = Vec::with_capacity(n);
    for (i, &byte) in shared.iter().enumerate() {
        match i % 32 {
            7 => continue,
            19 => mixed.push(b'C'),
            _ => (),
        }
        mixed.push(byte);
    }
    let mixed_case = Case {
        name: "mixed",
        q,
        targets: &[&mixed],
        d: distance(q, &mixed).unwrap(),
    };
    mixed_case.score("score", |q, t| distance(q, t).unwrap());
    mixed_case.runs(Global);
    let mut shifted = q.to_vec();
    shifted.rotate_left(97);
    let shift = Case {
        name: "shift",
        q,
        targets: &[&shifted],
        d: distance(q, &shifted).unwrap(),
    };
    shift.score("score", |q, t| distance(q, t).unwrap());
}

fn unequal(short: &[u8], ratio: usize) {
    let mut long = vec![b'N'; short.len() * ratio];
    for (chunk, &symbol) in long.chunks_exact_mut(ratio).zip(short) {
        chunk[1] = symbol;
    }
    let gap = long.len() - short.len();
    let embedded = Case {
        name: &format!("embedded-{ratio}"),
        q: short,
        targets: &[&long],
        d: gap,
    };
    embedded.bounded("k=gap", gap);
    long[(short.len() - 1) * ratio + 1] = b'N'; // one too few non-N symbols, late failure
    for (name, q, t) in [
        ("short-long", short, long.as_slice()),
        ("long-short", long.as_slice(), short),
    ] {
        let case = Case {
            name: &format!("{name}-{ratio}"),
            q,
            targets: &[t],
            d: gap + 1,
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        case.bounded("k=gap", gap);
        case.bounded("k=gap+1", gap + 1);
        case.score("hint=1", |q, t| distance_with_hint(q, t, 1).unwrap());
    }
}

fn ties(n: usize) {
    let t = vec![b'A'; n];
    let mut approx = [b'A'; 129];
    approx[64] = b'C';
    for (name, q, d) in [("exact", &[b'A'; 64][..], 0), ("approx", &approx[..], 1)] {
        let case = Case {
            name,
            q,
            targets: &[&t],
            d,
        };
        case.score("score", |q, t| infix_distance(q, t).unwrap());
        case.locate();
        for task in [Distance, Locations, Path] {
            case.alignment(Infix, task, q.len() - d, None);
        }
        case.runs(Infix);
    }
    let mut bs = vec![b'B'; 8 * n];
    let word = Case {
        name: "disjoint-word",
        q: &[b'A'; 64],
        targets: &[&bs[..n]],
        d: 64,
    };
    word.alignment(Infix, Locations, 1, None); // Edlib omits zero for whole words
    alias_ties(n / 4);
    let flat = Case {
        name: "plateau",
        q: b"A",
        targets: &[&bs],
        d: 1,
    };
    flat.alignment(Infix, Distance, 0, None);
    flat.alignment(Infix, Locations, 0, None);
    *bs.last_mut().unwrap() = b'A';
    let late = Case {
        name: "late",
        q: b"A",
        targets: &[&bs],
        d: 0,
    };
    late.alignment(Infix, Distance, bs.len(), None);
    late.alignment(Infix, Locations, bs.len(), None);
}

// A and a have equal query masks. N also matches C but occurs too
// early for an exact hit. Every shifted full window then fails to match.
fn alias_ties(m: usize) {
    let mut q = vec![b'A'; m];
    q[m - 1] = b'C';
    let mut t = b"Aa".repeat(3 * m / 4);
    let config = AlignConfig {
        mode: Infix,
        task: Locations,
        max_distance: Some(1),
        additional_equalities: &[
            EqualityPair::new(b'A', b'a'),
            EqualityPair::new(b'A', b'N'),
            EqualityPair::new(b'C', b'N'),
        ],
    };
    for (name, marker) in [("alias-clean", b'A'), ("alias-break", b'N')] {
        t[m - 2] = marker;
        Case {
            name,
            q: &q,
            targets: &[&t],
            d: 1,
        }
        .measure(
            "locations",
            config.max_distance,
            |q, t| align(q, t, &config).unwrap(),
            |a, t, hash| {
                let spans = (m - 1..=t.len()).map(|end| end.saturating_sub(m)..end);
                assert!(a.locations().unwrap().eq(spans));
                a.end_locations().hash(hash);
                a.start_locations().hash(hash);
                (a.edit_distance(), a.end_locations().len())
            },
        );
    }
}

fn reuse(q: &[u8]) {
    // Every window of length q.len() contains the central non-alphabet byte.
    let variants: [Vec<u8>; 8] = std::array::from_fn(|i| {
        let mut t = vec![b'N'; q.len() + 7];
        t[i..i + q.len()].copy_from_slice(q);
        t[i + q.len() / 2] = b'N';
        t
    });
    let targets = variants.each_ref().map(Vec::as_slice);
    for (name, targets) in [("reuse-1", &targets[..1]), ("reuse-8", &targets[..])] {
        Case {
            name,
            q,
            targets,
            d: 1,
        }
        .locate();
    }
}

// Neither end can be trimmed. Even a one-byte shorter prefix/suffix
// retains an absent symbol, so two substitutions are optimal in every mode.
fn profiles() {
    for (m, alphabet) in [
        (32, 4),
        (64, 4),
        (65, 1),
        (128, 4),
        (129, 4),
        (257, 7),
        (257, 8),
        (513, 20),
        (1025, 4),
        (4097, 4),
    ] {
        let q: Vec<_> = (0..m).map(|i| (i % alphabet) as u8).collect();
        let mut t = q.clone();
        t[0] = 255;
        t[m - 1] = 255;
        let case = Case {
            name: &format!("m{m}-a{alphabet}"),
            q: &q,
            targets: &[&t],
            d: 2,
        };
        case.score("prefix", |q, t| prefix_distance(q, t).unwrap());
        case.score("suffix", |q, t| suffix_distance(q, t).unwrap());
        case.score("infix", |q, t| infix_distance(q, t).unwrap());
        case.score("prefix-locate", |q, t| prefix_locate(q, t).unwrap().score);
        if m == 1025 {
            let pairs: Vec<_> = (10..250).map(|i| EqualityPair::new(i, i + 1)).collect();
            let cfg = AlignConfig {
                additional_equalities: &pairs,
                ..Default::default()
            };
            case.score("unused-pairs", |q, t| {
                align(q, t, &cfg).unwrap().edit_distance().unwrap()
            });
        }
    }
}

fn shortcuts(q: &[u8]) {
    let short = &q[..q.len() / 4 + 1];
    let mut long = vec![b'N'; short.len() * 4];
    for (chunk, &x) in long.chunks_exact_mut(4).zip(short) {
        chunk[1] = x;
    }
    let gap = long.len() - short.len();
    for (name, miss) in [
        ("embedded", None),
        ("late-fail", Some(short.len() - 1)),
        ("early-fail", Some(0)),
    ] {
        if let Some(i) = miss {
            long[4 * i + 1] = b'N';
        }
        let d = gap + usize::from(miss.is_some());
        let case = Case {
            name,
            q: &long,
            targets: &[short],
            d,
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        case.bounded("gap+8", gap + 8);
        case.alignment(Global, Distance, short.len(), None);
        case.alignment(Global, Locations, short.len(), Some(gap));
        case.measure(
            "infix-gap",
            Some(gap),
            |q, t| infix_distance_at_most(q, t, gap).unwrap(),
            |score, _, _| (score, 0),
        );
        case.measure(
            "infix-locate-gap",
            Some(gap),
            |q, t| infix_locate_at_most(q, t, gap).unwrap(),
            |hit, t, _| {
                if let Some(hit) = hit {
                    assert_eq!(hit.target, 0..t.len());
                    (Some(hit.score), 1)
                } else {
                    (None, 0)
                }
            },
        );
        case.score("infix", |q, t| infix_distance(q, t).unwrap());
        case.locate();
        case.score("prefix-locate", |q, t| prefix_locate(q, t).unwrap().score);
        for (api, mode) in [
            ("infix-ends", Infix),
            ("prefix-ends", AlignmentMode::Prefix),
        ] {
            let cfg = AlignConfig {
                mode,
                ..Default::default()
            };
            case.score(api, |q, t| {
                align(q, t, &cfg).unwrap().edit_distance().unwrap()
            });
        }
        if let Some(i) = miss {
            long[4 * i + 1] = short[i];
        }
    }
    // Cases where a gap-aware start is viable but insufficient, not just
    // embeddings that always hit on the first feasible attempt.
    for (gap, stride) in [
        (65, 4),
        (511, 4),
        (q.len() / 2, 4),
        (q.len() / 4, 128),
        (q.len() / 3, 128),
    ] {
        let mut t = q[gap..].to_vec();
        for x in t.iter_mut().step_by(stride) {
            *x = b'N';
        }
        let d = gap + t.len().div_ceil(stride);
        let case = Case {
            name: &format!("gap-{gap}"),
            q,
            targets: &[&t],
            d,
        };
        case.score("infix", |q, t| infix_distance(q, t).unwrap());
        case.score("prefix-locate", |q, t| prefix_locate(q, t).unwrap().score);
        case.score("infix-locate", |q, t| infix_locate(q, t).unwrap().score);
        for (api, mode) in [
            ("infix-ends", Infix),
            ("prefix-ends", AlignmentMode::Prefix),
            ("suffix", AlignmentMode::Suffix),
        ] {
            let cfg = AlignConfig {
                mode,
                ..Default::default()
            };
            case.score(api, |q, t| {
                align(q, t, &cfg).unwrap().edit_distance().unwrap()
            });
        }
    }
    let mut trimmed = q.to_vec();
    let mid = q.len() / 2;
    trimmed[mid] = b'N';
    let case = Case {
        name: "trimmed",
        q,
        targets: &[&trimmed],
        d: 1,
    };
    case.alignment(Global, Distance, q.len(), None);
    case.alignment(Global, Locations, q.len(), Some(1));
    case.bounded("vacuous-core", 1);
    let mut disjoint = q.to_vec();
    for x in disjoint.iter_mut().step_by(16) {
        *x = b'N';
    }
    let case = Case {
        name: "disjoint",
        q,
        targets: &[&disjoint],
        d: q.len().div_ceil(16),
    };
    case.alignment(Global, Distance, q.len(), None);
    case.alignment(Global, Locations, q.len(), None);
}

fn budgets(q: &[u8]) {
    let n = q.len();
    // Reciprocal edits defeat the literal diagonal certificate. Include the
    // first and last positions, so every bound applies to the same full core.
    for (name, step) in [("sparse", 256), ("medium", 16), ("dense", 2)] {
        let mut t = q.to_vec();
        for x in t.iter_mut().step_by(step) {
            *x = match *x {
                b'A' => b'C',
                b'C' => b'G',
                _ => b'A',
            };
        }
        t[0] = q[16];
        t[16] = q[0];
        let d = distance(q, &t).unwrap();
        let case = Case {
            name,
            q,
            targets: &[&t],
            d,
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        for (api, k) in [
            ("k=d-1", d - 1),
            ("k=d", d),
            ("k=d+1", d + 1),
            ("k=2d", 2 * d),
            ("k=n/2", n / 2),
            ("k=max", usize::MAX),
        ] {
            case.bounded(api, k);
        }
        for (api, hint) in [
            ("hint=0", 0),
            ("hint=64", 64),
            ("hint=d/2", d / 2),
            ("hint=d", d),
            ("hint=n/2", n / 2),
            ("hint=max", usize::MAX),
        ] {
            case.score(api, |q, t| distance_with_hint(q, t, hint).unwrap());
        }
        case.alignment(Global, Path, n, None);
        case.alignment(Global, Path, n, Some(usize::MAX));
    }
    // Restrictive before trimming, vacuous afterwards. Keep a multiword
    // core with shared mismatch alphabets so a diagonal proof can't hide it.
    let mut core = q.to_vec();
    core[0] = q[16];
    core[16] = q[0];
    core[n - 1] = b'N';
    let framed_q = [&[0; 128][..], q, &[255; 128]].concat();
    let framed_t = [&[0; 128][..], &core, &[255; 128]].concat();
    let framed = Case {
        name: "framed",
        q: &framed_q,
        targets: &[&framed_t],
        d: distance(q, &core).unwrap(),
    };
    framed.score("score", |q, t| distance(q, t).unwrap());
    framed.bounded("k=core", n);
    framed.bounded("k=max", usize::MAX);
    framed.alignment(Global, Locations, framed_t.len(), Some(n));

    // A dense middle can fool a prefix sample and vice versa. Keep a
    // reciprocal pair in the common alphabet to defeat diagonal proofs.
    for (name, center) in [("burst", true), ("quiet-center", false)] {
        let mut t = q.to_vec();
        for i in 0..n {
            if ((n / 4..3 * n / 4).contains(&i) == center) && i % 2 == 0 {
                t[i] = b'N';
            }
        }
        t[0] = q[16];
        t[16] = q[0];
        t[n - 1] = b'N';
        let d = distance(q, &t).unwrap();
        let case = Case {
            name,
            q,
            targets: &[&t],
            d,
        };
        case.bounded("k=d-1", d - 1);
        case.bounded("k=d", d);
        case.bounded("k=n/2", n / 2);
        for (api, hint) in [("hint=64", 64), ("hint=d", d), ("hint=max", usize::MAX)] {
            case.score(api, |q, t| distance_with_hint(q, t, hint).unwrap());
        }
    }
    // Clamping a zero hint to a nonzero gap must not cause logarithmically
    // many almost-identical scans of a wide band.
    let mut gapped = q[..n / 2].to_vec();
    for x in gapped.iter_mut().step_by(16) {
        *x = b'N';
    }
    let skew = Case {
        name: "skew",
        q,
        targets: &[&gapped],
        d: n - gapped.len() + gapped.len().div_ceil(16),
    };
    skew.score("hint=0", |q, t| distance_with_hint(q, t, 0).unwrap());
    skew.score("score", |q, t| distance(q, t).unwrap());
    // Similar, shifted and dissimilar cores at the 56-edit crossover.
    for shift in [4, 28, 29, 64, 256] {
        let mut target = q.to_vec();
        target.rotate_left(shift);
        target[0] = b'N';
        target[n - 1] = b'N';
        let case = Case {
            name: &format!("shift-{shift}"),
            q,
            targets: &[&target],
            d: distance(q, &target).unwrap(),
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        case.bounded("k=56", 56);
    }
    for d in [56, 57, 64, 65, 128] {
        let mut target = q.to_vec();
        target[0] = q[16];
        target[16] = q[0];
        for i in 1..=d - 2 {
            target[16 + i * (n - 17) / (d - 2)] = b'N';
        }
        let case = Case {
            name: &format!("spread-{d}"),
            q,
            targets: &[&target],
            d: distance(q, &target).unwrap(),
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        case.bounded("k=56", 56);
    }
    for m in [65, 129, 513, n] {
        let q = &q[..m];
        let mut t = q.to_vec();
        t[0] = q[16];
        t[16] = q[0];
        t[m - 1] = b'N';
        for (name, start) in [
            ("hit", None),
            ("early-miss", Some(0)),
            ("late-miss", Some(m - 60)),
        ] {
            let mut target = t.clone();
            if let Some(i) = start {
                target[i..i + 60].fill(b'N');
                // Keep the reciprocal pair, even on early misses.
                target[0] = q[16];
                target[16] = q[0];
            }
            let case = Case {
                name: &format!("slide-{m}-{name}"),
                q,
                targets: &[&target],
                d: distance(q, &target).unwrap(),
            };
            case.bounded("k=56", 56);
            case.bounded("k=8", 8);
            case.score("score", |q, t| distance(q, t).unwrap());
        }
    }
}

fn traceback() {
    for (m, n) in [
        (10, 70),
        (32, 129),
        (63, 1024),
        (64, 1024),
        (64, 8192),
        (64, 21845),
        (64, 21846),
        (65, 1024),
        (127, 1024),
        (129, 129),
    ] {
        let q = vec![b'A'; m];
        let t = vec![b'B'; n];
        let case = Case {
            name: &format!("leaf-{m}-{n}"),
            q: &q,
            targets: &[&t],
            d: n,
        };
        case.alignment(Global, Path, n, None);
        case.alignment(Global, Path, n, Some(n - 1));
    }
    // The same unaligned script can be inconclusive on a hit or on a miss.
    for n in [64, 256, 1536] {
        let q: Vec<_> = (0..n).map(|i| b"ACGT"[i % 4]).collect();
        let mut shifted = q.clone();
        shifted.rotate_left(1);
        let dense = vec![b'N'; n];
        let mut sparse = q.clone();
        sparse[0] = b'N';
        sparse[n - 1] = b'N';
        for (label, t, d) in [
            ("shift", &shifted, 2),
            ("dense", &dense, n),
            ("sparse", &sparse, 2),
        ] {
            let case = Case {
                name: &format!("{label}-{n}"),
                q: &q,
                targets: &[t],
                d,
            };
            case.alignment(Global, Path, n, Some(2));
        }
    }
}

fn history(smoke: bool) {
    // Contrast history saved but never read with an ambiguous cut whose
    // children can both be recovered without further Myers passes.
    {
        let n = if smoke { 16_384 } else { 8 * 1024 * 1024 };
        let q = b"ACGT".repeat(n / 4);
        let mut t = q.clone();
        t[n / 2] = b'N';
        Case {
            name: "one-substitution",
            q: &q,
            targets: &[&t],
            d: 1,
        }
        .alignment(Global, Path, n, None);
    }
    let mut q = vec![b'A'; 4095];
    q[4094] = b'B';
    Case {
        name: "one-edit-children",
        q: &q,
        targets: &[&[b'A'; 4096]],
        d: 2,
    }
    .alignment(Global, Path, 4096, Some(4095));

    // A failed tight search opens very few blocks in a long column.
    let hostile = if smoke { 4097 } else { 131073 };
    let q = vec![b'A'; hostile];
    let t = vec![b'N'; hostile];
    Case {
        name: "early-miss",
        q: &q,
        targets: &[&t],
        d: hostile,
    }
    .alignment(Global, Path, hostile, Some(2));
    for n in [1617, 2048, 4097, 8193, 16385] {
        let q = vec![b'A'; n];
        let shifted: Vec<_> = (0..n).map(|i| b"ACGT"[i % 4]).collect();
        let mut insert = shifted[1..].to_vec();
        insert.push(b'N');
        let shift = Case {
            name: &format!("indel-{n}"),
            q: &shifted,
            targets: &[&insert],
            d: 2,
        };
        shift.alignment(Global, Path, n, Some(2));
        shift.alignment(Global, Path, n, None);
        shift.runs(Global);
        let mut tied = q.clone();
        tied.push(b'A');
        let case = Case {
            name: &format!("tie-{n}"),
            q: &q,
            targets: &[&tied],
            d: 1,
        };
        case.alignment(Global, Path, tied.len(), Some(1));
        for (label, step) in [("thin", 512), ("retries", 16)] {
            let mut t = q.clone();
            for x in t.iter_mut().step_by(step) {
                *x = b'N';
            }
            let case = Case {
                name: &format!("{label}-{n}"),
                q: &q,
                targets: &[&t],
                d: n.div_ceil(step),
            };
            case.alignment(Global, Path, n, None);
            case.alignment(Global, Path, n, Some(case.d));
            case.alignment(Global, Path, n, Some(case.d - 1));
        }
    }
    if !smoke {
        // Large gap: three full checkpoints exceed the 1 MiB history cap.
        let q = vec![b'A'; 1 << 20];
        let t = [b'A'; 64];
        let case = Case {
            name: "exhaust",
            q: &q,
            targets: &[&t],
            d: q.len() - t.len(),
        };
        case.alignment(Global, Path, t.len(), Some(case.d));

        // A gap-only prefix hit reconstructs the whole target with a known
        // score. Force a large left leaf followed by a fresh right split.
        let skew = |name: &str, q: &[u8], t: &[u8]| {
            let d = q.len() - t.len();
            Case {
                name,
                q,
                targets: &[t],
                d,
            }
            .alignment(AlignmentMode::Prefix, Path, t.len(), Some(d));
        };
        let mut q = vec![b'B'; 65_536];
        q.resize(q.len() + (1 << 20), b'A');
        skew("leaf-before-split", &q, &t);

        // The first A forces an over-budget single-column leaf, then
        // only a three-row, two-column leaf remains.
        let mut q = vec![b'B'; 3_000_000];
        q.extend_from_slice(b"AAAB");
        skew("oversized-column", &q, b"AAA");
    }
}

// Include construction and destruction in each batch. Distinct leading
// flanks identify each target; no target contains the missing X markers.
#[cfg(edlib_reuse)]
fn prepared_infix() {
    for m in [32, 193] {
        for d in [0, 1, m / 4] {
            let mut q: Vec<_> = (0..m).map(|i| b"ACGT"[i % 4]).collect();
            for i in 0..d {
                q[4 * i] = b'X';
            }
            let mut span = q.clone();
            for i in 0..d {
                span[4 * i] = b'A';
            }
            let variants: Vec<_> = (0..1024u32)
                .map(|id| {
                    let mut t = Vec::with_capacity(m + 32);
                    let bits = id.wrapping_mul(0x9e37_79b1);
                    t.extend((0..16).map(|i| b"ACGT"[((bits >> (2 * i)) & 3) as usize]));
                    t.extend_from_slice(&span);
                    t.extend_from_slice(b"ACGTACGTACGTACGT");
                    t
                })
                .collect();
            let targets: Vec<_> = variants.iter().map(Vec::as_slice).collect();
            for count in [1, 8, 64, 1024] {
                let c = Case {
                    name: &format!("reuse-{m}-{d}-{count}"),
                    q: &q,
                    targets: &targets[..count],
                    d,
                };
                c.score("one-shot", |q, t| infix_distance(q, t).unwrap());
                c.batch(
                    "prepared",
                    None,
                    1,
                    |q| rust_edlib::InfixQuery::new(q).unwrap(),
                    |p, _, t| p.distance(t).unwrap(),
                    |s, _, _| (Some(s), 0),
                );
                if d != 0 {
                    c.measure(
                        "one-shot-bounded",
                        Some(d),
                        |q, t| infix_distance_at_most(q, t, d).unwrap(),
                        |s, _, _| (s, 0),
                    );
                    c.batch(
                        "prepared-bounded",
                        Some(d),
                        1,
                        |q| rust_edlib::InfixQuery::new(q).unwrap(),
                        |p, _, t| p.distance_at_most(t, d).unwrap(),
                        |s, _, _| (s, 0),
                    );
                }
            }
        }
    }
}

const DNA: &[u8; 4] = b"ACGT";

fn next_random(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *state
}

fn dna_reference(n: usize, mut state: u32) -> Vec<u8> {
    (0..n)
        .map(|_| DNA[(next_random(&mut state) >> 30) as usize])
        .collect()
}

// Restart the edit stream for each distribution on the same reference.
// Rates are per million bases, one per quarter of the target.
fn mixed_query(q: &mut Vec<u8>, t: &[u8], seed: u32, ppm: [u64; 4]) -> usize {
    let mut state = seed.wrapping_mul(0xcf2b_513d);
    let mut edits = 0;
    q.clear();
    for (i, &base) in t.iter().enumerate() {
        let draw = (u64::from(next_random(&mut state)) * 1_000_000) >> 32;
        if draw >= ppm[4 * i / t.len()] {
            q.push(base);
            continue;
        }
        edits += 1;
        match (next_random(&mut state) >> 16) % 3 {
            0 => {
                let original = DNA.iter().position(|&b| b == base).unwrap();
                let offset = 1 + (next_random(&mut state) >> 16) as usize % 3;
                q.push(DNA[(original + offset) % 4]);
            }
            1 => {
                q.push(DNA[(next_random(&mut state) >> 30) as usize]);
                q.push(base);
            }
            _ => {} // Delete the base.
        }
    }
    edits
}

fn mixed_regressions(smoke: bool) {
    let mut q = Vec::with_capacity(1_000_000 + 128);
    for seed in 1..=12u32 {
        // Keep the full-size near miss (2) and sparse overestimate (6).
        if smoke && !matches!(seed, 2 | 6) {
            continue;
        }
        let reference = dna_reference(1_000_000, seed.wrapping_mul(0x84c9_62b5));
        for (n, pattern, ppm) in [
            (100_000, "1%", [10_000; 4]),
            (1_000_000, "0.01%", [100; 4]),
            (1_000_000, "0.1%", [1_000; 4]),
            (65_536, "front-1.5%-0.2%", [15_000, 2_000, 2_000, 2_000]),
            (65_536, "back-1.5%-0.2%", [2_000, 2_000, 2_000, 15_000]),
        ] {
            let t = &reference[..n];
            let planted = mixed_query(&mut q, t, seed, ppm);
            // Indels can cancel. Get the realized score without relying on
            // the unbounded retry schedule under measurement.
            let d = distance_at_most(&q, t, planted).unwrap().unwrap();
            Case {
                name: &format!("mixed-{n}-{pattern}-s{seed}"),
                q: &q,
                targets: &[t],
                d,
            }
            .score("score", |q, t| distance(q, t).unwrap());
        }
    }
}

fn regressions(smoke: bool) {
    mixed_regressions(smoke);

    // N and X are absent from the query. Each costs one edit, and the
    // insertion keeps the two halves off the same diagonal.
    let n = 65_536;
    let q = dna_reference(n, 1);
    let mut t = Vec::with_capacity(n + 1);
    for (location, dense, step) in [
        ("front", 0..n / 4, 64),
        ("back", 3 * n / 4 + 1..n, 64),
        ("middle", n / 4..3 * n / 4, 96),
    ] {
        t.clear();
        let mut d = 1;
        for (i, &base) in q.iter().enumerate() {
            if i == n / 2 {
                t.push(b'X');
            }
            let stride = if dense.contains(&i) { step } else { 8 * step };
            if i % stride == 0 || i == n - 1 {
                t.push(b'N');
                d += 1;
            } else {
                t.push(base);
            }
        }
        Case {
            name: &format!("cluster-{n}-{location}-step{step}-s1"),
            q: &q,
            targets: &[&t],
            d,
        }
        .score("score", |q, t| distance(q, t).unwrap());
    }

    for m in [33, 63, 65, 8192, 32_768] {
        let mut q = vec![b'A'; m];
        let mut t = vec![b'A'; 2 * m + 1];
        for (label, i) in [("middle", m / 2), ("edge", m - 1)] {
            q[i] = b'C';
            Case {
                name: &format!("repeat-{m}-{label}"),
                q: &q,
                targets: &[&t],
                d: 1,
            }
            .score("infix", |q, t| infix_distance(q, t).unwrap());
            q[i] = b'A';
        }

        // The only exact match ends at the last byte and starts inside
        // the first one-edit hit, so restarting at that hit's end loses it.
        q[m - 1] = b'C';
        t[..m].fill(b'G');
        t[2 * m] = b'C';
        Case {
            name: &format!("late-overlap-{m}"),
            q: &q,
            targets: &[&t],
            d: 0,
        }
        .measure(
            "infix-k=1",
            Some(1),
            |q, t| infix_distance_at_most(q, t, 1).unwrap(),
            |score, _, _| (score, 0),
        );
    }
}

fn width(smoke: bool, filter: &str) {
    for (label, alphabet) in [("local", 4), ("carry", 97)] {
        let mut source: Vec<_> = (0..8192).map(|i| (i % alphabet) as u8).collect();
        let q = &source[..4097];
        let mut t = q.to_vec();
        // Crossing mismatch alphabets defeat the literal certificate. A dense
        // center prevents the wide-bound pilot from replacing the sweep.
        t[0] = q[1];
        t[1] = q[0];
        t[q.len() - 1] = 255;
        t[1984..2016].fill(255);
        let d = std::cell::OnceCell::new();
        let widths = [1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 16, 17, 24, 32, 33, 48, 64];
        // Include both sides of the score crossover and the old sparse cliff.
        let bounds = widths
            .into_iter()
            .filter(|&w| !smoke || matches!(w, 1 | 3 | 7 | 12 | 24 | 32 | 48))
            .map(|w| (format!("{label}-{w}"), 64 * w))
            .chain([191, 193, 194, 2047, 2049].map(|k| (format!("{label}-k{k}"), k)));
        for (name, k) in bounds {
            if name.contains(filter) {
                Case {
                    name: &name,
                    q,
                    targets: &[&t],
                    d: *d.get_or_init(|| distance(q, &t).unwrap()),
                }
                .bounded("bound", k);
            }
        }

        let name = format!("{label}-widen");
        if name.contains(filter) {
            for v in t.iter_mut().step_by(8) {
                *v = 255;
            }
            t[0] = q[1];
            let retry = Case {
                name: &name,
                q,
                targets: &[&t],
                d: distance(q, &t).unwrap(),
            };
            retry.score("score", |q, t| distance(q, t).unwrap());
            retry.alignment(Global, Path, t.len(), None);
        }

        // Each unknown byte costs one edit. Include one- and two-word
        // controls as well as leaves wide enough to trace in a single pass.
        for (suffix, n, d) in [
            ("leaf-64", 64, 32),
            ("leaf-128", 128, 64),
            ("leaf", 1024, 512),
            ("leaf-1536", 1536, 1024),
            ("leaf-1537", 1537, 1024),
            ("leaf-1600-k192", 1600, 192),
            ("leaf-1600-k193", 1600, 193),
        ] {
            let name = format!("{label}-{suffix}");
            if name.contains(filter) {
                let mut wide = q[..n].to_vec();
                wide[..d - 1].fill(255);
                wide[n - 1] = 255;
                Case {
                    name: &name,
                    q: &q[..n],
                    targets: &[&wide],
                    d,
                }
                .alignment(Global, Path, n, Some(d));
            }
        }

        // A unit path preserves orientation. A score-only API could swap
        // inputs and turn these short target strips into a one-word query.
        for n in [15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 97] {
            let name = format!("{label}-strip-{n}");
            if !name.contains(filter) || (smoke && !matches!(n, 31 | 32 | 33 | 95 | 96 | 97)) {
                continue;
            }
            let mut short = q[..n].to_vec();
            short[0] = 255;
            short[n - 1] = 255;
            let d = 1024 - n + 2;
            Case {
                name: &name,
                q: &q[..1024],
                targets: &[&short],
                d,
            }
            .alignment(Global, Path, n, Some(d));
        }

        // The full band doesn't fit a single saved trace. Use the same
        // known score for a configured distance with a real extra equality.
        let checkpoint = format!("{label}-checkpoint");
        // At 4,097 bytes a cutoff of 4,097 would be vacuous. Use the same
        // 128-word profile on both sides of the wide sparse fallback.
        let configured = [
            (format!("{label}-custom"), 2048),
            (format!("{label}-wide-k4096"), 4096),
            (format!("{label}-wide-k4097"), 4097),
        ];
        let mut selected = configured
            .into_iter()
            .filter(|(name, _)| name.contains(filter))
            .peekable();
        if checkpoint.contains(filter) || selected.peek().is_some() {
            let mut target = source.clone();
            for byte in target.iter_mut().step_by(4) {
                *byte = 255;
            }
            let d = source.len() / 4;
            if checkpoint.contains(filter) {
                Case {
                    name: &checkpoint,
                    q: &source,
                    targets: &[&target],
                    d,
                }
                .alignment(Global, Path, target.len(), Some(d));
            }
            if selected.peek().is_some() {
                // In carry-custom only the first query bit matches 254.
                // It generates a minus carry into a run of empty words.
                if alphabet == 97 {
                    source[0] = 253;
                }
                target[0] = 254;
                target[1] = 255; // Keep exactly d forced substitutions.
                for (name, k) in selected {
                    let config = AlignConfig {
                        max_distance: Some(k),
                        additional_equalities: &[EqualityPair::new(source[0], 254)],
                        ..Default::default()
                    };
                    Case {
                        name: &name,
                        q: &source,
                        targets: &[&target],
                        d,
                    }
                    .measure(
                        "distance",
                        Some(k),
                        |q, t| align(q, t, &config).unwrap().edit_distance(),
                        |score, _, _| (score, 0),
                    );
                }
            }
        }
    }
}

// Offset the planted hits one query at a time rather than reporting every
// lane at once. Both visitor shapes use the same input windows.
#[cfg(any(edlib_neon_panel, edlib_simd))]
fn staggered(t: &[u8], m: usize, count: usize) -> Vec<&[u8]> {
    (0..count)
        .map(|i| {
            let start = i * (t.len() - m) / count;
            &t[start..start + m]
        })
        .collect()
}

#[cfg(edlib_simd)]
mod simd {
    use super::*;
    use rust_edlib::ShortInfixBatch;
    use std::ops::ControlFlow;

    fn compare(name: &str, q: &[u8], t: &[u8], planted: usize, trace: bool) {
        // The generated script is an upper bound; indels can cancel.
        let d = distance_at_most(q, t, planted).unwrap().unwrap();
        assert_ne!(d, 0, "{name} needs a nonzero score for the cutoff miss");
        let case = Case {
            name,
            q,
            targets: &[t],
            d,
        };
        case.score("score", |q, t| distance(q, t).unwrap());
        if t.len() < 1_000_000 {
            case.bounded("k=d", d);
            case.bounded("k=d-1", d - 1);
        }
        if trace {
            for (api, hint) in [("hint=d/4", d / 4), ("hint=d", d), ("hint=2d", 2 * d)] {
                case.score(api, |q, t| distance_with_hint(q, t, hint).unwrap());
            }
            case.alignment(Global, Path, t.len(), None);
            case.runs(Global);
        }
    }

    fn sizes(seed: u32, smoke: bool, filter: &str) {
        let mut query = Vec::new();
        for n in [64, 128, 256, 512, 1024, 4096, 10_000, 100_000, 1_000_000] {
            if smoke && !matches!(n, 64 | 1024 | 4096 | 10_000) {
                continue;
            }
            // Filtering out a long pair must also skip building and scoring it.
            let dna = std::cell::OnceCell::new();
            let reference = || dna.get_or_init(|| dna_reference(n, seed.wrapping_mul(0x84c9_62b5)));
            for (pattern, edits) in [("exact", 0), ("single", 1), ("sparse", 8)] {
                let name = format!("{pattern}-{n}-s{seed}");
                if !name.contains(filter) || (edits == 8 && n < 1024) {
                    continue;
                }
                let t = reference();
                query.clear();
                query.extend_from_slice(t);
                for i in 0..edits {
                    let j = if edits == 1 { n / 2 } else { i * (n - 1) / 7 };
                    query[j] = if t[j] == b'A' { b'C' } else { b'A' };
                }
                let d = if edits <= 1 {
                    edits
                } else {
                    distance_at_most(&query, t, edits).unwrap().unwrap()
                };
                Case {
                    name: &name,
                    q: &query,
                    targets: &[t],
                    d,
                }
                .score("score", |q, t| distance(q, t).unwrap());
            }

            let rates: &[(&str, u64)] = match n {
                1_000_000 => &[("0.01%", 100)],
                100_000 => &[("0.1%", 1000), ("1%", 10_000)],
                4096 | 10_000 => &[
                    ("1%", 10_000),
                    ("5%", 50_000),
                    ("10%", 100_000),
                    ("20%", 200_000),
                ],
                _ => &[("20%", 200_000)],
            };
            for &(rate, ppm) in rates {
                let name = format!("mixed-{n}-{rate}-s{seed}");
                if name.contains(filter) {
                    let t = reference();
                    let planted = mixed_query(&mut query, t, seed, [ppm; 4]);
                    let trace = matches!((n, ppm), (1024 | 10_000, 200_000) | (4096, 100_000));
                    compare(&name, &query, t, planted, trace);
                }
            }
        }
    }

    fn distributions(seed: u32, filter: &str) {
        let state = seed.wrapping_mul(0x84c9_62b5);
        let n = 4096;
        let dna = std::cell::OnceCell::new();
        let reference = || dna.get_or_init(|| dna_reference(n, state));
        let cluster = format!("cluster-{n}-s{seed}");
        if cluster.contains(filter) {
            let mut q = Vec::with_capacity(n);
            let t = reference();
            let planted = mixed_query(&mut q, t, seed, [1000, 200_000, 200_000, 1000]);
            compare(&cluster, &q, t, planted, false);
        }
        let insert = format!("insert-{n}-s{seed}");
        let delete = format!("delete-{n}-s{seed}");
        if insert.contains(filter) || delete.contains(filter) {
            // Absent markers at both ends prevent trimming to a trivial gap.
            let q = reference();
            let gap = 1024;
            let mut t = Vec::with_capacity(n + gap);
            t.extend_from_slice(&q[..n / 2]);
            t.resize(t.len() + gap, 255);
            t.extend_from_slice(&q[n / 2..]);
            t[0] = 255;
            *t.last_mut().unwrap() = 255;
            if insert.contains(filter) {
                compare(&insert, &t, q, gap + 2, true);
            }
            if delete.contains(filter) {
                compare(&delete, q, &t, gap + 2, true);
            }
        }
        let repeat = format!("repeat-{n}-s{seed}");
        if repeat.contains(filter) {
            let q: Vec<_> = reference()[..8].iter().copied().cycle().take(n).collect();
            let mut t = q.clone();
            t.rotate_left(1);
            for byte in t.iter_mut().step_by(8) {
                *byte = 255;
            }
            compare(&repeat, &q, &t, n / 8 + 2, false);
        }
        let binary = format!("binary-{n}-s{seed}");
        if binary.contains(filter) {
            let mut rng = state;
            let q: Vec<_> = (0..n)
                .map(|_| (next_random(&mut rng) >> 24) as u8)
                .collect();
            let mut t = q.clone();
            for byte in t.iter_mut().step_by(8) {
                *byte ^= 255;
            }
            compare(&binary, &q, &t, n / 8, true);
        }
        let divergent = format!("divergent-{n}-s{seed}");
        if divergent.contains(filter) {
            let t = dna_reference(n, !state);
            compare(&divergent, reference(), &t, n, false);
        }
    }

    fn batches(seed: u32, smoke: bool, filter: &str) {
        for n in [128, 4096] {
            let dna = std::cell::OnceCell::new();
            for (m, lanes) in [(8, 32), (16, 16), (32, 8), (64, 4)] {
                let counts = [1, lanes - 1, lanes, lanes + 1, 2 * lanes, 2 * lanes + 1]
                    .into_iter()
                    .chain((2 * lanes < 64).then_some(64));
                for count in counts {
                    let in_smoke = if n == 128 {
                        count == 2 * lanes
                    } else {
                        count == lanes || count == lanes + 1
                    };
                    if smoke && !in_smoke {
                        continue;
                    }
                    let name = format!("batch-{m}x{count}-n{n}-s{seed}");
                    if !name.contains(filter) {
                        continue;
                    }
                    let t = dna.get_or_init(|| dna_reference(n, seed));
                    let mut queries = staggered(t, m, count);
                    if count % lanes == 1 && count > 1 {
                        queries[count - 1] = queries[0];
                    }
                    let batch = ShortInfixBatch::new(&queries).unwrap();
                    let k = 2;
                    let expected = batch_op::BatchOp::Infix.validate(&batch, &queries, t, k);
                    // Keep this cheap, order-independent visitor in the timed
                    // scan. Exact per-query verification above is not timed.
                    let empty = (usize::MAX, 0usize, 0u64);
                    let record =
                        |hits: &mut (usize, usize, u64), index: usize, end: usize, score: usize| {
                            hits.0 = hits.0.min(score);
                            hits.1 += 1;
                            let key = ((index * (n + 1) + end) * (m + 1) + score) as u64;
                            let mix = key.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23);
                            hits.2 = hits.2.wrapping_add(mix);
                            ControlFlow::<()>::Continue(())
                        };
                    Case {
                        name: &name,
                        q: queries[0],
                        targets: &[t],
                        d: 0,
                    }
                    .batch(
                        "scan",
                        Some(k),
                        count,
                        |_| (),
                        |_, _, t| {
                            let mut hits = empty;
                            let _ = batch
                                .endpoints_at_most(t, k, |i, end, d| record(&mut hits, i, end, d))
                                .unwrap();
                            hits
                        },
                        |hits, _, hash| {
                            assert_eq!(hits.1, expected);
                            hits.2.hash(hash);
                            (Some(hits.0), hits.1)
                        },
                    );
                }
            }
        }
    }

    // Only one query matches. A late half-row should stop immediately;
    // a later group has to wait for the preceding group to finish.
    fn early_stops(filter: &str) {
        for (m, index, n) in [
            (1, 8, 1_000_000),
            (32, 8, 1_000_000),
            (64, 4, 1_000_000),
            (8, 32, 4096),
            (16, 16, 4096),
            (8, 64, 4096),
            (16, 32, 4096),
            (32, 16, 4096),
            (64, 8, 4096),
        ] {
            let name = format!("stop-{m}x{}-n{n}", index + 1);
            if !name.contains(filter) {
                continue;
            }
            let target = vec![b'A'; n];
            let miss = vec![b'B'; m];
            let mut queries = vec![miss.as_slice(); index];
            queries.push(&target[..m]);
            let batch = ShortInfixBatch::new(&queries).unwrap();
            let k = 0;

            // Only the last lane can report, at every end from m through n.
            // Compare both complete streams to that exact sequence without
            // retaining a million hits. The measured visitor still breaks.
            for singles in [false, true] {
                let mut ends = m..=n;
                let mut check = |i, end, score| {
                    assert_eq!((i, score), (index, 0));
                    assert_eq!(ends.next(), Some(end));
                    ControlFlow::Continue(())
                };
                if singles {
                    for i in 0..queries.len() {
                        let flow = batch
                            .query_endpoints_at_most(i, &target, k, |end, d| check(i, end, d))
                            .unwrap();
                        assert!(flow.is_continue());
                    }
                } else {
                    let flow = batch.endpoints_at_most(&target, k, check).unwrap();
                    assert!(flow.is_continue());
                }
                assert!(ends.next().is_none());
            }

            Case {
                name: &name,
                q: queries[0],
                targets: &[&target],
                d: 0,
            }
            .batch(
                "break",
                Some(k),
                queries.len(),
                |_| (),
                |_, _, t| {
                    let mut hit = None;
                    let flow = batch
                        .endpoints_at_most(t, k, |i, end, score| {
                            hit = Some((i, end, score));
                            ControlFlow::Break(())
                        })
                        .unwrap();
                    (flow, hit)
                },
                |result, _, hash| {
                    assert_eq!(result, (ControlFlow::Break(()), Some((index, m, 0))));
                    result.1.hash(hash);
                    (Some(0), 1)
                },
            );
        }
    }

    pub(super) fn run(smoke: bool, filter: &str) {
        early_stops(filter);
        for seed in [2, 6] {
            sizes(seed, smoke, filter);
            distributions(seed, filter);
            batches(seed, smoke, filter);
            if smoke {
                break;
            }
        }
    }
}

fn main() {
    #[cfg(target_arch = "x86_64")]
    eprintln!(
        "runtime x86_64 avx2={} avx512f={} avx512bw={}",
        is_x86_feature_detected!("avx2"),
        is_x86_feature_detected!("avx512f"),
        is_x86_feature_detected!("avx512bw")
    );
    #[cfg(target_arch = "aarch64")]
    eprintln!(
        "runtime aarch64 neon={}",
        std::arch::is_aarch64_feature_detected!("neon")
    );
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    eprintln!("runtime {} portable", std::env::consts::ARCH);
    #[cfg(edlib_heap)]
    let columns = "allocs_per_call\tpeak_bytes\tretained_bytes_per_call";
    #[cfg(edlib_counters)]
    let columns = WORK_COLUMNS;
    #[cfg(not(any(edlib_heap, edlib_counters)))]
    let columns = "calls_per_sample\tns_per_call";
    let mut args = std::env::args().skip(1);
    let panel = args.next().unwrap();
    let smoke = args.next().as_deref() == Some("--smoke");
    let filter = args.next().unwrap_or_default();
    #[cfg(any(edlib_neon_panel, edlib_simd))]
    if panel == "neon" || panel == "search" {
        return neon::run(columns, smoke, panel == "neon", &filter);
    }
    #[cfg(edlib_incremental)]
    if panel == "incremental" {
        return incremental::run(columns, smoke, &filter);
    }
    println!("case\tm\tn\ttargets\td\tstatus\tspans\tchecksum\tqueries\tk\t{columns}");
    match panel.as_str() {
        "profiles" => return profiles(),
        "trace" => return traceback(),
        "history" => return history(smoke),
        "regressions" => return regressions(smoke),
        #[cfg(edlib_schedule_panel)]
        "schedule" => return schedule::run(smoke, &filter),
        "width" => return width(smoke, &filter),
        #[cfg(edlib_simd)]
        "simd" => return simd::run(smoke, &filter),
        #[cfg(edlib_reuse)]
        "reuse" => return prepared_infix(),
        _ => (),
    }
    let n = if smoke { 1025 } else { 4097 };
    let mut state = 1u32;
    let mut q: Vec<_> = (0..n)
        .map(|_| b"ACG"[((next_random(&mut state) >> 16) % 3) as usize])
        .collect();
    q[0] = b'A';
    q[16] = b'C';
    match panel.as_str() {
        "shortcuts" => return shortcuts(&q),
        "budgets" => return budgets(&q),
        _ => (),
    }
    global(&q);
    unequal(&q[..n / 4 + 1], 4);
    unequal(&q[..65], 256);
    ties(if smoke { 1024 } else { 16_384 });
    reuse(&q[..n / 2 + 1]);
}
