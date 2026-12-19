//! Global scores only. Keep comparison inputs, cutoffs and estimates identical
//! across libraries; Case checks each result outside the measurement.
use super::{Case, DNA, distance, distance_with_hint, dna_reference, mixed_query, next_random};
use rust_edlib::GlobalProbe;

fn scores(case: &Case<'_>) {
    case.score("exact", |q, t| distance(q, t).unwrap());
    if case.d > 0 {
        case.bounded("miss", case.d - 1);
    }
    case.bounded("hit", case.d);
    let shorter = case.q.len().min(case.targets[0].len());
    // Cap extra slack on long inputs in case the center pilot is misleading.
    case.bounded("loose", case.d + shorter.min(10_000) / 8);
}

// Same LCG streams as edlib-bench's substitution_pair and mutated_query.
// Vary the alphabet without changing the number or order of draws.
fn comparison(filter: &str) {
    for (n, d) in [(63, 8), (64, 8), (65, 8), (512, 24), (4096, 160)] {
        let name = format!("ref-sub-{n}");
        if !name.contains(filter) {
            continue;
        }
        let mut state = 1;
        let q: Vec<_> = (0..n)
            .map(|_| b"ACG"[(next_random(&mut state) >> 16) as usize % 3])
            .collect();
        let mut t = q.clone();
        for i in 0..d {
            t[i * n / d] = b'T';
        }
        scores(&Case {
            name: &name,
            q: &q,
            targets: &[&t],
            d,
        });
    }
    let bytes: [u8; 256] = std::array::from_fn(|i| i as u8);
    for (n, source, ppm, alphabet, d) in [
        (500, 500, 10_000, DNA.as_slice(), 1),
        (1000, 1000, 10_000, DNA, 7),
        (4096, 4096, 10_000, DNA, 36),
        (4096, 4096, 0, DNA, 0),
        (4096, 4096, 1_000, DNA, 3),
        (4096, 4096, 200_000, DNA, 746),
        (10_000, 10_000, 1_000, DNA, 7),
        (4000, 1000, 10_000, DNA, 2995),
        (1000, 1000, 200_000, b"01", 144),
        (1000, 1000, 200_000, DNA, 158),
        (1000, 1000, 200_000, &bytes, 165),
    ] {
        let name = format!("ref-mix-{n}-{ppm}-a{}", alphabet.len());
        if !name.contains(filter) {
            continue;
        }
        let mut reference = 1;
        let mut edits = 42;
        let mut q = Vec::new();
        let mut t = Vec::new();
        let index = |rng: &mut u32| (next_random(rng) >> (32 - alphabet.len().ilog2())) as usize;
        for i in 0..n {
            let b = index(&mut reference);
            t.push(alphabet[b]);
            if i >= source {
                continue;
            }
            if u64::from(next_random(&mut edits)) >= ((ppm as u64) << 32) / 1_000_000 {
                q.push(alphabet[b]);
                continue;
            }
            match (next_random(&mut edits) >> 16) % 3 {
                0 => {
                    let offset =
                        1 + (next_random(&mut edits) >> 16) as usize % (alphabet.len() - 1);
                    q.push(alphabet[(b + offset) % alphabet.len()]);
                }
                1 => {
                    q.push(alphabet[index(&mut edits)]);
                    q.push(alphabet[b]);
                }
                _ => {}
            }
        }
        scores(&Case {
            name: &name,
            q: &q,
            targets: &[&t],
            d,
        });
        if n != source {
            scores(&Case {
                name: &format!("{name}-reverse"),
                q: &t,
                targets: &[&q],
                d,
            });
        }
    }
}

fn controls(case: &Case<'_>) {
    let n = case.q.len().max(case.targets[0].len());
    case.bounded("plus", case.d + 1);
    case.bounded("wide", n - 1);
    case.bounded("max", usize::MAX);
    for (label, h) in [
        ("low", 0),
        ("slide", 56),
        ("accurate", case.d),
        ("high", usize::MAX),
    ] {
        case.score(label, |q, t| distance_with_hint(q, t, h).unwrap());
    }
    case.measure(
        "probe",
        Some(case.d),
        |q, t| GlobalProbe::new(q, t).distance_at_most(case.d).unwrap(),
        |d, _, _| (d, 0),
    );
}

pub(super) fn run(smoke: bool, filter: &str) {
    comparison(filter);
    // A missing symbol costs one edit per occurrence. Insert the first one
    // to defeat diagonal certification while preserving a known optimum.
    for d in [31, 32, 55, 56, 57, 63, 64, 65, 96, 129, 511, 512, 513] {
        let name = format!("band-{d}");
        if !name.contains(filter) {
            continue;
        }
        let n = if d < 511 { 2048 } else { 8192 };
        let q = dna_reference(n, 37);
        let mut t = q.clone();
        t.insert(0, 0);
        for i in 1..d {
            t[i * n / (d - 1)] = 0;
        }
        let case = Case {
            name: &name,
            q: &q,
            targets: &[&t],
            d,
        };
        scores(&case);
        case.bounded("plus", d + 1);
        if matches!(d, 56 | 57 | 65 | 513) {
            case.score("low", |q, t| distance_with_hint(q, t, 0).unwrap());
            case.score("high", |q, t| distance_with_hint(q, t, usize::MAX).unwrap());
        }
    }
    for seed in [3u32, 19, 101] {
        let mut q = Vec::new();
        for (n, ppm) in [
            (128, 50_000),
            (512, 20_000),
            (1024, 50_000),
            (4096, 10_000),
            (4096, 20_000),
            (4096, 200_000),
            (10_000, 1000),
            (65_536, 3000),
            (100_000, 10_000),
            (1_000_000, 40),
        ] {
            let name = format!("dna-{n}-{ppm}-s{seed}");
            if !name.contains(filter) || (smoke && n > 10_000) {
                continue;
            }
            let t = dna_reference(n, seed.wrapping_mul(0x84c9_62b5));
            let planted = mixed_query(&mut q, &t, seed, [ppm; 4]);
            let d = rust_edlib::distance_at_most(&q, &t, planted)
                .unwrap()
                .unwrap();
            let case = Case {
                name: &name,
                q: &q,
                targets: &[&t],
                d,
            };
            scores(&case);
            if n == 1024 || n == 4096 || n == 10_000 {
                controls(&case);
            }
        }
        if smoke {
            break;
        }
    }
    for (family, n) in [
        ("disjoint", 512),
        ("disjoint", 4096),
        ("overlap", 4096),
        ("dense", 65_536),
        ("late-conflict", 65_536),
        ("early", 4096),
        ("late", 4096),
        ("center", 4096),
        ("tiny", 8),
        ("false-anchors", 4096),
        ("markers", 4096),
        ("markers", 16384),
        ("backloaded", 8192),
        ("quarter-burst", 1000),
        ("periodic", 4096),
        ("protein", 2048),
        ("unrelated", 2048),
        ("gap", 4096),
    ] {
        let name = format!("trap-{family}-{n}");
        if !name.contains(filter) {
            continue;
        }
        let mut q = dna_reference(n, 13);
        let mut t = q.clone();
        match family {
            "dense" => t.fill(0),
            "tiny" => t.reverse(),
            "false-anchors" => {
                q = (0..n).map(|i| (i / 20 % 2) as u8).collect();
                t.clone_from(&q);
                t.rotate_left(1);
            }
            "markers" => {
                q = (0..n).map(|i| (i % 4) as u8).collect();
                for i in (0..n).step_by(64) {
                    if i.abs_diff(n / 2) > 128 {
                        q[i] = 255;
                    }
                }
                t.clone_from(&q);
                t.rotate_left(12);
            }
            "backloaded" => {
                t.insert(0, 0);
                for i in 0..159 {
                    t[n - i * 18] = 0;
                }
            }
            "quarter-burst" => {
                t[n / 4..n / 4 + 253].fill(0);
                t.insert(0, 0);
                t[n] = 0;
            }
            "unrelated" => t = dna_reference(n, 91),
            "periodic" => {
                q = (0..n).map(|i| (i % 3) as u8).collect();
                t.clone_from(&q);
                t.rotate_left(1);
            }
            "early" | "late" | "center" => {
                let start = match family {
                    "early" => 0,
                    "late" => n - 70,
                    _ => n / 2,
                };
                t[start..start + 70].fill(0);
                t[0] = 0;
                t.push(0);
            }
            "gap" => {
                t.splice(..0, [0; 511]);
                t.push(0);
                t[n / 2] = 0;
            }
            "protein" => {
                let mut state = 23;
                q = (0..n)
                    .map(|_| ((next_random(&mut state) >> 16) % 20) as u8)
                    .collect();
                t.clone_from(&q);
                t.rotate_left(7);
                t[n / 2] = 0;
            }
            _ => {
                for i in 0..24 {
                    t[i * (n - 1) / 23] = 0;
                }
                if family != "disjoint" {
                    let pos = if family == "overlap" { 1 } else { n - 1 };
                    q[pos] = 0;
                    t[pos] = q[0];
                }
            }
        }
        let d = distance(&q, &t).unwrap();
        let case = Case {
            name: &name,
            q: &q,
            targets: &[&t],
            d,
        };
        if family != "dense" {
            scores(&case);
            controls(&case);
        }
        if family == "markers" {
            case.bounded("k1024", 1024);
        }
        if family == "backloaded" {
            case.bounded("twice", 2 * d);
            case.score("over", |q, t| distance_with_hint(q, t, d + 1).unwrap());
        }
        for k in [1, 31, 32, 56, 57, 511, 512, 513] {
            case.bounded(&format!("k{k}"), k);
        }
    }
}
