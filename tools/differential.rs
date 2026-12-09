// Compile this same public-API consumer against two separately built rlibs.
// Output contains scores only. Each process validates its own optimal paths.
use rust_edlib::{AlignConfig, AlignmentMode, AlignmentTask, EditOperation, align, align_runs,
    distance, distance_at_most};

fn replay(q: &[u8], t: &[u8], d: usize, ops: impl Iterator<Item = EditOperation>) {
    let (mut i, mut j, mut cost) = (0, 0, 0);
    for op in ops {
        use EditOperation::*;
        if matches!(op, Match | Mismatch) { assert_eq!(q[i] == t[j], op == Match); }
        i += usize::from(op != Delete);
        j += usize::from(op != Insert);
        cost += usize::from(op != Match);
        assert!(i <= q.len() && j <= t.len());
    }
    assert_eq!((i, j, cost), (q.len(), t.len(), d));
}

fn check(q: &[u8], t: &[u8]) {
    let d = distance(q, t).unwrap();
    // Levenshtein costs and the public cutoff are unsigned. At zero there
    // is no representable cutoff below optimum; None means *unbounded*.
    let mut limits = vec![None, Some(d), Some(d + 1), Some(usize::MAX)];
    if let Some(k) = d.checked_sub(1) { limits.push(Some(k)); }
    for limit in limits {
        let expected = limit.is_none_or(|k| d <= k).then_some(d);
        if let Some(k) = limit { assert_eq!(distance_at_most(q, t, k).unwrap(), expected); }
        for task in [AlignmentTask::Distance, AlignmentTask::Path] {
            let a = align(q, t, &AlignConfig { task, max_distance: limit, ..Default::default() }).unwrap();
            assert_eq!(a.edit_distance(), expected);
            assert!(a.end_offsets().eq(expected.map(|_| t.len())));
            if task == AlignmentTask::Path && expected.is_some() {
                assert!(a.locations().unwrap().eq([0..t.len()]));
                replay(q, t, d, a.path().unwrap().iter().copied());
            } else { assert!(a.path().is_none()); }
        }
        let hit = align_runs(q, t, AlignmentMode::Global, limit, &[]).unwrap();
        assert_eq!(hit.as_ref().map(|h| h.score), expected);
        if let Some(hit) = hit {
            assert_eq!(hit.target, 0..t.len());
            assert!(hit.runs.windows(2).all(|w| w[0].op != w[1].op));
            replay(q, t, d, hit.runs.into_iter().flat_map(|r| {
                assert!(r.len > 0);
                std::iter::repeat_n(r.op, r.len)
            }));
        }
    }
    println!("{} {} {}", q.len(), t.len(), d);
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> { (0..n).map(|_| self.next() as u8).collect() }
}

fn main() {
    #[cfg(target_arch = "x86_64")]
    eprintln!("runtime avx512f available: {}", is_x86_feature_detected!("avx512f"));
    // Single-call, non-timed dispatch inspection using caller-supplied raw
    // bytes. Do not call distance when inspecting path-only dispatch.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.is_empty() {
        assert_eq!(args.len(), 4, "usage: check score|path|runs QUERY TARGET none|CUTOFF");
        let q = std::fs::read(&args[1]).unwrap();
        let t = std::fs::read(&args[2]).unwrap();
        let limit = (args[3] != "none").then(|| args[3].to_str().unwrap().parse::<usize>().unwrap());
        let score = match args[0].to_str().unwrap() {
            "score" => match limit {
                Some(k) => distance_at_most(&q, &t, k).unwrap(),
                None => Some(distance(&q, &t).unwrap()),
            },
            "path" => {
                let a = align(&q, &t, &AlignConfig { task: AlignmentTask::Path,
                    max_distance: limit, ..Default::default() }).unwrap();
                if let Some(d) = a.edit_distance() {
                    assert!(a.locations().unwrap().eq([0..t.len()]));
                    replay(&q, &t, d, a.path().unwrap().iter().copied());
                }
                a.edit_distance()
            }
            "runs" => align_runs(&q, &t, AlignmentMode::Global, limit, &[]).unwrap().map(|h| {
                assert_eq!(h.target, 0..t.len());
                replay(&q, &t, h.score, h.runs.iter().flat_map(|r| std::iter::repeat_n(r.op, r.len)));
                h.score
            }),
            _ => panic!("expected score, path or runs"),
        };
        println!("{score:?}");
        return;
    }
    let mut rng = Rng(0xc6a4_a793_5bd1_e995);
    let both = |q: &[u8], t: &[u8]| { check(q, t); check(t, q); };
    check(b"", b"");
    both(b"", &[255, 0, 128]);
    let alphabet: Vec<_> = (0..=255).collect();
    check(&alphabet, &alphabet);
    for n in [1, 7, 8, 9, 31, 32, 33, 63, 64, 65, 127, 128, 129, 447, 448, 449,
              511, 512, 513, 575, 576, 577, 1023, 1024, 1025] {
        let q = rng.bytes(n);
        both(&q, &rng.bytes(n + 1));
        both(&q, &q[1..]);
    }
    for i in 0..96 {
        let n = rng.next() % 1200;
        let m = rng.next() % 1400;
        let mut q = rng.bytes(n);
        let mut t = rng.bytes(m);
        if i % 2 == 0 { for x in q.iter_mut().chain(&mut t) { *x &= 3; } }
        both(&q, &t);
    }
    // Carry propagation over all-one words; narrow moving bands and splits.
    let q = vec![0; 8193];
    let mut t = q.clone();
    for i in (0..t.len()).step_by(997) { t[i] = 255; }
    t.insert(17, 128);
    both(&q, &t);
    // Closed-form sparse substitutions around the first word and its rounded
    // trace capacity. Every 255 requires a distinct edit, in either direction.
    let q: Vec<_> = rng.bytes(7137).into_iter().map(|x| x % 255).collect();
    for edits in [63, 64, 65, 94, 95, 96, 97] {
        let mut t = q.clone();
        for byte in t.iter_mut().step_by(q.len() / edits).take(edits) { *byte = 255; }
        assert_eq!(distance(&q, &t).unwrap(), edits);
        both(&q, &t);
    }
    // A quiet sample followed by a high-cost suffix: a too-small projected
    // retry budget must widen again. Reverse order covers the opposite skew.
    let mut a = rng.bytes(2433);
    let mut b = a.clone();
    b[0] ^= 1;
    for x in &mut b[900..] { *x ^= 255; }
    both(&a, &b);
    a.reverse(); b.reverse();
    both(&a, &b);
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
    both(&q, &t);
}
