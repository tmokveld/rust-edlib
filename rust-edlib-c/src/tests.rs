use crate::common::{limits, quadratic};
use crate::ffi::{self, Bytes, Equality};
use crate::pair::*;
use crate::results::*;
use crate::{Error, OK};
use rust_edlib::{AlignmentMode::*, EqualityPair};
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;

fn bytes(input: &[u8]) -> Bytes {
    Bytes {
        data: input.as_ptr(),
        len: input.len(),
    }
}

#[test]
fn panics_do_not_escape_or_publish_partial_handles() {
    let mut slot = ptr::dangling_mut::<u64>();
    // SAFETY: exclusive output pointer; the initial sentinel is never dereferenced.
    let status = unsafe { ffi::handle(&mut slot, || panic!("adapter test")) };
    assert_eq!(status, Error::Panic as i32);
    assert!(slot.is_null());
    let status = ffi::guard(|| {
        rayon::join(|| panic!("worker test"), || ());
        Ok(())
    });
    assert_eq!(status, Error::Panic as i32);
}

#[test]
fn rejects_wrapping_and_unaddressable_storage_before_reading() {
    let mut score = 123;
    for (data, len) in [
        (ptr::without_provenance(usize::MAX - 1), 3),
        (ptr::dangling(), usize::MAX),
    ] {
        // SAFETY: invalid address ranges are rejected by size arithmetic
        // before references are formed; the output and empty string are valid.
        let status =
            unsafe { rust_edlib_score(Bytes { data, len }, bytes(b""), ptr::null(), &mut score) };
        assert_eq!(status, Error::Overflow as i32);
    }
}

#[test]
fn binary_equalities_and_all_report_tasks_match_scalar_dp() {
    let pairs = [
        Equality {
            first: 0,
            second: 255,
        },
        Equality {
            first: 255,
            second: 128,
        },
    ];
    let oracle = [EqualityPair::new(0, 255), EqualityPair::new(255, 128)];
    for m in [0, 1, 2, 63, 64, 65, 127, 128, 129] {
        let q: Vec<u8> = [0, 1, 0, 128].into_iter().cycle().take(m).collect();
        let mut embedded = vec![4, 2];
        embedded.extend(q.iter().map(|&b| if b == 0 { 255 } else { b }));
        embedded.extend([1, 1, 1]);
        for t in [&[][..], &[16, 9, 13], &embedded] {
            for (code, mode) in [(0, Global), (1, Prefix), (2, Suffix), (3, Infix)] {
                let expected = quadratic(&q, t, mode, &oracle);
                for k in limits(expected.distance) {
                    let opts = Options {
                        struct_size: size_of::<Options>() as u32,
                        mode: code,
                        has_cutoff: k.is_some().into(),
                        cutoff: k.unwrap_or(0),
                        equalities: pairs.as_ptr(),
                        equality_count: pairs.len(),
                        ..Options::default()
                    };
                    let miss = k.is_some_and(|k| k < expected.distance);
                    let status = if miss { Error::Miss as i32 } else { OK };
                    let (query, target) = (bytes(&q), bytes(t));
                    let mut score = 0;
                    let mut location = MaybeUninit::uninit();
                    // SAFETY: all arrays and the options object outlive these
                    // calls. Outputs are read only on OK; results are released
                    // after the last use of their borrowed strings.
                    unsafe {
                        assert_eq!(rust_edlib_score(query, target, &opts, &mut score), status);
                        assert_eq!(
                            rust_edlib_locate(query, target, &opts, location.as_mut_ptr()),
                            status
                        );
                        if !miss {
                            assert_eq!(score, expected.distance);
                            let hit = location.assume_init();
                            let i = if mode == Prefix {
                                expected.ends.len() - 1
                            } else {
                                0
                            };
                            assert_eq!(
                                (hit.score, hit.target_start, hit.target_end),
                                (score, expected.starts[i], (expected.ends[i] + 1) as usize)
                            );
                        }
                        for task in 0..=2 {
                            let mut rows = ptr::null_mut();
                            assert_eq!(
                                rust_edlib_align_all(query, target, &opts, task, &mut rows),
                                status
                            );
                            if miss {
                                assert!(rows.is_null());
                                continue;
                            }
                            assert_eq!(rust_edlib_results_count(rows), expected.ends.len());
                            for (i, &end) in expected.ends.iter().enumerate() {
                                let mut hit = MaybeUninit::uninit();
                                assert_eq!(rust_edlib_results_get(rows, i, hit.as_mut_ptr()), OK);
                                let hit = hit.assume_init();
                                assert_eq!(hit.location.score, expected.distance);
                                assert_eq!(hit.location.target_end, (end + 1) as usize);
                                assert_eq!(hit.has_start, u32::from(task != 0));
                                if task != 0 {
                                    assert_eq!(hit.location.target_start, expected.starts[i]);
                                }
                                assert_eq!(hit.has_path, u32::from(task == 2 && i == 0));
                            }
                            if task == 2 {
                                let mut text = MaybeUninit::uninit();
                                assert_eq!(
                                    rust_edlib_results_cigar(rows, 0, 0, text.as_mut_ptr()),
                                    OK
                                );
                                let text = text.assume_init();
                                let cigar = CStr::from_ptr(text.data).to_bytes();
                                assert_eq!(cigar.len(), text.len);
                                replay(
                                    cigar,
                                    &q,
                                    &t[expected.starts[0]..(expected.ends[0] + 1) as usize],
                                    &oracle,
                                    score,
                                );
                            }
                            rust_edlib_results_free(rows);
                        }
                    }
                }
            }
        }
    }
}

fn replay(cigar: &[u8], q: &[u8], t: &[u8], pairs: &[EqualityPair], distance: usize) {
    let (mut i, mut j, mut edits, mut count) = (0, 0, 0, 0);
    for &op in cigar {
        if op.is_ascii_digit() {
            count = count * 10 + usize::from(op - b'0');
            continue;
        }
        assert!(count > 0 && matches!(op, b'=' | b'X' | b'I' | b'D'));
        for _ in 0..count {
            if matches!(op, b'=' | b'X') {
                assert_eq!(crate::common::equal(q[i], t[j], pairs), op == b'=');
            }
            i += usize::from(op != b'D');
            j += usize::from(op != b'I');
            edits += usize::from(op != b'=');
        }
        count = 0;
    }
    assert_eq!((i, j, edits, count), (q.len(), t.len(), distance, 0));
}
