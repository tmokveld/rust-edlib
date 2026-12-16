#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentMode::*, EqualityPair, GlobalProbe, RunAlignment, align,
    align_runs, distance_with_hint,
};
use rust_edlib_fuzz::{
    Input,
    common::{
        Expected, MODES, Snapshot, TASKS, assert_snapshot, check_literal, quadratic, replay_runs,
    },
};

fn check(
    q: &[u8],
    t: &[u8],
    mode: AlignmentMode,
    pairs: &[EqualityPair],
    expected: &Expected,
    limit: Option<usize>,
    hint: usize,
) {
    for task in TASKS {
        let config = AlignConfig {
            mode,
            task,
            max_distance: limit,
            additional_equalities: pairs,
        };
        let result = align(q, t, &config).unwrap();
        assert_snapshot(q, t, &config, expected, &Snapshot::capture(&result));
    }

    // Run traceback may choose a different optimum from unit traceback.
    let d = expected.distance;
    let score = limit.is_none_or(|k| d <= k).then_some(d);
    let check_runs = |result: Option<RunAlignment>| {
        assert_eq!(result.as_ref().map(|hit| hit.score), score);
        if let Some(hit) = result {
            match mode {
                Global => assert_eq!(hit.target, 0..t.len()),
                Prefix => assert_eq!(hit.target.start, 0),
                Suffix => assert_eq!(hit.target, expected.starts[0]..t.len()),
                Infix => (),
            }
            replay_runs(q, t, pairs, &hit);
        }
    };
    check_runs(align_runs(q, t, mode, limit, pairs).unwrap());
    if pairs.is_empty() {
        check_literal(q, t, mode, limit, expected);
        if mode == Global {
            assert_eq!(distance_with_hint(q, t, hint), Ok(d));
            let probe = GlobalProbe::new(q, t);
            if let Some(diagonal) = probe.diagonal_score() {
                assert_eq!(q.len(), t.len());
                assert_eq!(diagonal, d);
            }
            assert_eq!(
                probe.distance_at_most(limit.unwrap_or(usize::MAX)),
                Ok(score)
            );
            check_runs(probe.align_runs(limit).unwrap());
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(input) = Input::parse(data) else {
        return;
    };
    let (q, t, pairs) = (input.query, input.target, input.pairs());
    let mode = MODES[usize::from(input.flags & 3)];
    let expected = quadratic(q, t, mode, pairs);
    let limit = input.cutoff(expected.distance);
    check(q, t, mode, pairs, &expected, limit, input.limit);

    // Exercise long moving bands without quadratic reference work. Every 255
    // needs one edit; removing or replacing just those markers realizes it.
    if input.flags & 0x7f == 0x20 && !t.is_empty() {
        let n = 1023 + q.len();
        let stride = 4 + input.limit % 64;
        let mut a = Vec::with_capacity(n);
        let mut b = Vec::with_capacity(n);
        let mut distance = 0;
        for (i, &byte) in t.iter().cycle().take(n).enumerate() {
            let edit = i % stride == 0 || i == n - 1;
            a.push(if edit { 255 } else { byte & 127 });
            if !edit || byte & 128 == 0 {
                b.push(byte & 127);
            }
            distance += usize::from(edit);
        }
        if input.flags & 0x80 != 0 {
            std::mem::swap(&mut a, &mut b);
        }
        let expected = Expected {
            distance,
            ends: vec![b.len() as isize - 1],
            starts: vec![0],
        };
        check(&a, &b, Global, &[], &expected, Some(distance), input.limit);
    }
});
