use rust_edlib::{IncrementalGlobal, IncrementalGlobalState};
use std::hint::black_box;
use std::time::Instant;

fn scores(state: &IncrementalGlobalState<'_>, check: bool) -> usize {
    let scores = black_box(state.distances());
    if check {
        for score in scores {
            println!("{score}");
        }
    }
    scores.iter().sum()
}

fn measure(count: usize, mode: &str, check: bool, mut run: impl FnMut() -> usize) {
    let expected = run();
    if check {
        return;
    }
    let n = if count == 1 { 200 } else { 50 };
    let start = Instant::now();
    let total: usize = (0..n).map(|_| black_box(run())).sum();
    let ns = start.elapsed().as_nanos() as f64 / n as f64;
    assert_eq!(total, n * expected);
    println!("{count}\t{mode}\t{expected}\t{ns:.1}");
}

fn main() {
    let check = std::env::args().nth(1).as_deref() == Some("check");
    let raw = std::fs::read("fixture.bin").unwrap();
    let (target, rest) = raw.split_at(2048);
    let (other, mut rest) = rest.split_at(2048);
    let long: Vec<_> = (0..8)
        .map(|i| rest.split_off(..1152 + 256 * i).unwrap())
        .collect();
    assert!(rest.is_empty());
    for queries in [&[&target[..16]][..], &long] {
        let prepared = IncrementalGlobal::new(queries).unwrap();
        let empty = prepared.start().unwrap();
        let mut state = empty.clone();
        measure(queries.len(), "push", check, || {
            state.clone_from(&empty);
            for &byte in target {
                state.push(byte).unwrap();
            }
            scores(&state, check)
        });
        measure(queries.len(), "extend", check, || {
            state.clone_from(&empty);
            state.extend(target).unwrap();
            scores(&state, check)
        });
        measure(queries.len(), "branch", check, || {
            let mut trunk = prepared.start().unwrap();
            let mut fork = trunk.clone();
            let mut total = 0;
            for (regular, variant) in target.chunks(256).zip(other.chunks(256)) {
                fork.clone_from(&trunk);
                fork.extend(variant).unwrap();
                trunk.extend(regular).unwrap();
                total += scores(&fork, check) + scores(&trunk, check);
            }
            total
        });
    }
}
