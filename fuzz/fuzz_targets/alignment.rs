#![no_main]

use libfuzzer_sys::fuzz_target;
use rust_edlib::{
    AlignConfig, AlignmentMode, AlignmentMode::*, AlignmentTask, EditOperation, EqualityPair,
    GlobalProbe, RunAlignment, align, align_runs, distance_with_hint,
};
use rust_edlib_fuzz::{
    Input,
    common::{
        Expected, MODES, Snapshot, TASKS, assert_snapshot, check_literal, one_edit_split,
        quadratic, replay_runs,
    },
    one_edit::ExpectedEdit,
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
    if mode == Infix && pairs.is_empty() {
        return check_infix(q, t, expected, limit);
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

fn check_infix(q: &[u8], t: &[u8], expected: &Expected, limit: Option<usize>) {
    let first = check_literal(q, t, Infix, limit, expected);
    let runs = align_runs(q, t, Infix, limit, &[]).unwrap();
    assert_eq!(runs.as_ref().map(|hit| &hit.target), first.as_ref());
    if let Some(hit) = runs {
        assert_eq!(hit.score, expected.distance);
        replay_runs(q, t, &[], &hit);
    }
}

fn check_markers(
    q: &[u8],
    t: &[u8],
    pairs: &[EqualityPair],
    distance: usize,
    cutoff: usize,
    hint: usize,
) {
    let expected = Expected {
        distance,
        ends: vec![t.len() as isize - 1],
        starts: vec![0],
    };
    check(q, t, Global, pairs, &expected, Some(cutoff), hint);
}

// E, shape, flags, motif. The guards force exactly this span: losing a
// boundary shifts two distinct markers or removes one on top of the edit.
// Keep the oracle linear even across the logical traceback threshold.
fn one_edit(shape: u8, flags: u8, motif: &[u8]) {
    use EditOperation::{Delete, Insert, Mismatch};

    const SHAPES: [(EditOperation, usize); 3] = [
        (Mismatch, one_edit_split(Mismatch)),
        (Insert, one_edit_split(Insert)),
        (Delete, one_edit_split(Delete)),
    ];
    let (edit, split) = SHAPES[usize::from((flags >> 2) & 3).min(2)];
    let mode = MODES[usize::from(flags & 3)];
    let lengths = [
        8,
        15,
        16,
        31,
        32,
        63,
        64,
        65,
        127,
        128,
        129,
        255,
        256,
        257,
        split - 1,
        split,
    ];
    let n = lengths[usize::from(shape & 15)];
    let m = n + usize::from(edit == Insert) - usize::from(edit == Delete);
    let at = match shape >> 4 {
        0 => 2,
        1 => m - 3,
        2 => n / 2 - 1,
        3 => n / 2,
        4 => n / 2 + 1,
        5 => 63,
        6 => 64,
        _ => 2 + usize::from(motif[0]) % (m - 4),
    }
    .min(m - 3);
    let end = if flags & 32 != 0 {
        m - 2
    } else {
        at + usize::from(edit != Delete)
    };
    let mut q: Vec<_> = motif.iter().map(|b| 8 + (b & 63)).cycle().take(m).collect();
    q[..2].copy_from_slice(&[0, 1]);
    q[m - 2..].copy_from_slice(&[2, 3]);
    q[at..end].fill(252);
    let mut t = q.clone();
    let extra = [
        EqualityPair::new(0, 255),
        EqualityPair::new(252, 253),
        EqualityPair::new(253, 254),
    ];
    let pairs: &[EqualityPair] = if flags & 16 != 0 {
        t[0] = 255;
        t[at..end].fill(253);
        for byte in q[at..end].iter_mut().skip(1).step_by(2) {
            *byte = 254;
        }
        &extra
    } else {
        &[]
    };
    let leaf = match edit {
        Insert => {
            t.remove(at);
            end - 1
        }
        Delete => {
            t.insert(at, if pairs.is_empty() { 252 } else { 253 });
            end
        }
        Mismatch => {
            t[at] = 254; // 252 ~ 253 ~ 254 does not make this a match.
            at
        }
        EditOperation::Match => unreachable!(),
    };
    let max_distance = match flags >> 6 {
        0 => None,
        3 => Some(0),
        // Force a full-width Global cut rather than a backend-specific
        // narrow trace on bounded hits beyond the leaf threshold.
        _ if mode == Global && n == split => Some(m.max(n) - 1),
        k => Some(usize::from(k)),
    };
    let config = AlignConfig {
        mode,
        task: AlignmentTask::Path,
        max_distance,
        additional_equalities: pairs,
    };
    let expected = Expected {
        distance: 1,
        starts: vec![0],
        ends: vec![n as isize - 1],
    };
    // At most one split. A deletion crossing the midpoint takes the
    // last position on its left. Unbounded Global records a thin trace.
    let split_trace = n == split && (mode != Global || max_distance.is_some());
    let unit = if split_trace && edit == Delete && at < n / 2 {
        leaf.min(n / 2 - 1)
    } else {
        leaf
    };
    ExpectedEdit {
        op: edit,
        unit_at: unit,
        leaf_at: leaf,
    }
    .check(&q, &t, &config, &expected);
}

// W, shape, flags, repeating motif. Hit both sides of four words and of
// the 64-bit trace budget (27 * 24 bytes per column at 1618/1619 columns).
// The longest shape crosses multiple checkpoints. No quadratic DP here.
fn wide(shape: u8, flags: u8, motif: &[u8]) {
    let m = [255, 256, 257, 1024, 1025, 1619, 1620, 8193][usize::from(shape & 7)];
    let sparse = flags & 1 != 0;
    let custom = flags & 2 != 0;
    let miss = flags & 4 != 0;
    let reverse = flags & 8 != 0;
    let extra = [EqualityPair::new(b'A', b'N'), EqualityPair::new(b'N', b'C')];
    let pairs: &[EqualityPair] = if custom { &extra } else { &[] };

    // A never matches the other side, even via A=N and N=C. Delete the
    // first A and replace all remaining As to realize that lower bound.
    // The unequal lengths and mismatched ends defeat diagonal and trim proofs.
    let mut a = Vec::with_capacity(m);
    let mut b = Vec::with_capacity(m - 1);
    let mut distance = 0;
    for (i, &byte) in motif.iter().cycle().take(m).enumerate() {
        let edit = i == m - 1
            || match m {
                255..=257 => i % 8 != 1,
                // Keep 53 real matches but force > 24*64 edits, so even
                // the band-aware trace needs all 26 words on both sides
                // of the 1618/1619-column boundary.
                1619 | 1620 => i % 31 != 1,
                8193 => i % 8 == 0,
                _ => i % 2 == 0,
            };
        let literal = byte & 63;
        let (x, y) = if edit {
            distance += 1;
            (b'A', if custom { b'C' } else { literal })
        } else if sparse && i == 1 {
            // The first target column matches only bit 1. With P initially
            // all ones, its sum carries through every subsequent active word.
            (b'S', b'S')
        } else if custom && i % 4 == 1 {
            (b'N', b'C')
        } else {
            (literal, literal)
        };
        a.push(x);
        if i != 0 {
            b.push(y);
        }
    }
    if reverse {
        std::mem::swap(&mut a, &mut b);
    }
    let k = distance - usize::from(miss);
    check_markers(&a, &b, pairs, distance, k, distance);
}

// R, shape, flags, motif. Reserve three symbols outside the motif so
// mutations can change the winning phases without erasing every edit.
fn repeats(shape: u8, flags: u8, motif: &[u8]) {
    let m = [7, 15, 31, 63, 64, 65, 127, 129][usize::from(shape & 7)];
    let pattern = motif.iter().take(31).map(|b| b & 3).cycle();
    let mut t: Vec<_> = pattern.take(3 * m + 5).collect();
    let mut q = t[..m].to_vec();
    if flags & 1 != 0 {
        q.fill(0);
        t.fill(0);
        for b in t.iter_mut().skip(m - 1).step_by(m) {
            *b = 254;
        }
    } else {
        q[usize::from(shape >> 3) % m] = 254;
        if flags & 2 != 0 {
            q[m - 1] = 254;
        }
    }
    if flags & 4 != 0 {
        t[m + usize::from(flags) % m] = 253;
    }
    let extra = [EqualityPair::new(0, 255), EqualityPair::new(255, 253)];
    let pairs: &[EqualityPair] = if flags & 8 != 0 {
        for b in t.iter_mut().step_by(3) {
            if *b == 0 {
                *b = 255;
            }
        }
        &extra
    } else {
        &[]
    };
    let expected = quadratic(&q, &t, Infix, pairs);
    let limit = (flags & 16 != 0).then_some(expected.distance);
    check(&q, &t, Infix, pairs, &expected, limit, 0);
}

// I, shape, flags, motif. An exact copy completes its own one-short
// prefix, overlaps an edited period, or follows a whole edited copy.
// In the last two layouts, test the first of tied exact or one-edit hits.
fn improvements(shape: u8, flags: u8, motif: &[u8]) {
    let lengths = [
        1, 2, 7, 8, 15, 16, 17, 31, 32, 63, 64, 65, 95, 127, 128, 129,
    ];
    let m = lengths[usize::from(shape & 15)];
    let pad = usize::from(shape >> 4);
    let layout = flags & 3;
    let near = match layout {
        0 => 0,
        1 => motif.len().min(m),
        _ => m,
    };
    let gap = if layout < 2 {
        0
    } else {
        usize::from(flags >> 6)
    };
    let q: Vec<_> = motif.iter().map(|&b| b.min(254)).cycle().take(m).collect();
    let mut t = Vec::with_capacity(pad + near + gap + m + usize::from(layout == 2) * m);
    t.resize(pad, 255);
    if near != 0 {
        t.extend_from_slice(&q[..near]);
        t[pad + usize::from(motif[0]) % near] = 255;
        t.resize(t.len() + gap, 255);
    }
    if layout == 3 {
        t.extend_from_within(pad..pad + m);
    } else {
        t.extend_from_slice(&q);
        if layout == 2 {
            t.extend_from_slice(&q);
        }
    }

    let limit = match (flags >> 2) & 3 {
        0 => None,
        1 => Some(1),
        2 => Some(0),
        _ => Some(usize::MAX),
    };
    let expected = quadratic(&q, &t, Infix, &[]);
    check_infix(&q, &t, &expected, limit);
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

    if let &[tag, shape, flags, ref motif @ ..] = data
        && !motif.is_empty()
    {
        match tag {
            b'E' => one_edit(shape, flags, motif),
            b'I' => improvements(shape, flags, motif),
            b'R' => repeats(shape, flags, motif),
            b'W' => wide(shape, flags, motif),
            _ => {}
        }
    }

    // Exercise long moving bands without quadratic reference work. Every 255
    // needs one edit; removing or replacing just those markers realizes it.
    if input.flags & 0x7f == 0x20 && !t.is_empty() {
        // The high bit selects a large rectangle. The dense checkpoint
        // seeds add 192 rows so even the band-aware trace exceeds 1 MiB.
        let base = if input.limit & 0x80 == 0 { 1023 } else { 2047 };
        let n = base + q.len();
        // Wide trials with a compact, dense alphabet exercise the local
        // carry kernel; keep the sparse byte-alphabet cases as controls.
        let wide = input.limit & 0xc0 == 0xc0;
        let stride = 4 + input.limit % 64;
        let mut a = Vec::with_capacity(n);
        let mut b = Vec::with_capacity(n);
        let mut distance = 0;
        for (i, &byte) in t.iter().cycle().take(n).enumerate() {
            let (edit, symbol, delete) = if wide {
                // Reserve four distinct symbols every 32 positions so every
                // full word stays dense, even in reverse. Fuzz the remaining
                // symbols and which side of each interior pair is edited.
                let pair = i / 2;
                let slot = pair % 16;
                let symbol = if slot < 4 { slot as u8 } else { byte & 3 };
                let side = usize::from(t[pair % t.len()] >> 7);
                // Delete the first marker rather than substituting it. The
                // lengths differ, ruling out the literal diagonal shortcut.
                (i % 2 == side, symbol, i == 0)
            } else {
                (i % stride == 0, byte & 127, byte & 128 != 0)
            };
            let edit = edit || i == 0 || i == n - 1;
            a.push(if edit { 255 } else { symbol });
            if !edit || !delete {
                b.push(symbol);
            }
            distance += usize::from(edit);
        }
        if input.flags & 0x80 != 0 {
            std::mem::swap(&mut a, &mut b);
        }
        check_markers(&a, &b, &[], distance, distance, input.limit);
    }
});
