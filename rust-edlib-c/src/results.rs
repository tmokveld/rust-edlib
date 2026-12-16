//! Preserve native storage: an Edlib report has arrays of starts and ends,
//! not a full path object per tie. Format strings only on first access.
use crate::{Error, Result, Status, ffi};
use rust_edlib::{Alignment, CigarFormat, RunAlignment};
use std::ffi::c_char;
use std::ops::Range;
use std::sync::OnceLock;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Location {
    pub score: usize,
    pub query_start: usize,
    pub query_end: usize,
    pub target_start: usize,
    pub target_end: usize,
}

impl Location {
    pub fn new(score: usize, query_len: usize, target: Range<usize>) -> Self {
        Self {
            score,
            query_start: 0,
            query_end: query_len,
            target_start: target.start,
            target_end: target.end,
        }
    }
}

#[repr(C)]
pub(crate) struct Hit {
    pub location: Location,
    pub has_start: u32,
    pub has_path: u32,
}

#[repr(C)]
pub(crate) struct Text {
    pub data: *const c_char,
    pub len: usize,
}

#[repr(C)]
pub(crate) struct Stats {
    pub matches: usize,
    pub mismatches: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub insertion_runs: usize,
    pub deletion_runs: usize,
    pub aligned_columns: usize,
    pub gap_opens: usize,
    pub identity: f64,
    pub query_coverage: f64,
    pub target_coverage: f64,
}

type Cigars = [OnceLock<String>; 2];

pub(crate) struct Trace {
    path: RunAlignment,
    target_len: usize,
    cigars: Cigars,
}

impl Trace {
    pub fn new(path: RunAlignment, target_len: usize) -> Self {
        Self {
            path,
            target_len,
            cigars: Cigars::default(),
        }
    }
}

enum Rows {
    One(Trace),
    Many(Vec<Option<Trace>>),
    Report {
        alignment: Alignment,
        target_len: usize,
        cigars: Cigars,
    },
}

pub(crate) struct Results {
    query_len: usize,
    rows: Rows,
}

enum Path<'a> {
    Runs(&'a RunAlignment),
    Units(&'a Alignment),
}

struct View<'a> {
    hit: Hit,
    target_len: usize,
    path: Option<Path<'a>>,
    cigars: &'a Cigars,
}

impl Results {
    pub fn one(query_len: usize, trace: Trace) -> Self {
        Self {
            query_len,
            rows: Rows::One(trace),
        }
    }

    pub fn many(query_len: usize, traces: Vec<Option<Trace>>) -> Self {
        Self {
            query_len,
            rows: Rows::Many(traces),
        }
    }

    pub fn report(query_len: usize, target_len: usize, alignment: Alignment) -> Result<Self> {
        alignment.edit_distance().ok_or(Error::Miss)?;
        Ok(Self {
            query_len,
            rows: Rows::Report {
                alignment,
                target_len,
                cigars: Cigars::default(),
            },
        })
    }

    fn len(&self) -> usize {
        match &self.rows {
            Rows::One(_) => 1,
            Rows::Many(traces) => traces.len(),
            Rows::Report { alignment, .. } => alignment.end_locations().len(),
        }
    }

    fn view(&self, index: usize) -> Result<View<'_>> {
        let trace = match &self.rows {
            Rows::One(trace) if index == 0 => trace,
            Rows::One(_) => return Err(Error::Index),
            Rows::Many(traces) => traces
                .get(index)
                .ok_or(Error::Index)?
                .as_ref()
                .ok_or(Error::Miss)?,
            Rows::Report {
                alignment,
                target_len,
                cigars,
            } => {
                let end = alignment.end_offset(index).ok_or(Error::Index)?;
                let start = alignment.start_locations().map(|starts| starts[index]);
                let path = index == 0 && alignment.path().is_some();
                let score = alignment.edit_distance().ok_or(Error::Miss)?;
                return Ok(View {
                    hit: Hit {
                        location: Location::new(score, self.query_len, start.unwrap_or(0)..end),
                        has_start: start.is_some().into(),
                        has_path: path.into(),
                    },
                    target_len: *target_len,
                    path: path.then_some(Path::Units(alignment)),
                    cigars,
                });
            }
        };
        Ok(View {
            hit: Hit {
                location: Location::new(
                    trace.path.score,
                    self.query_len,
                    trace.path.target.clone(),
                ),
                has_start: 1,
                has_path: 1,
            },
            target_len: trace.target_len,
            path: Some(Path::Runs(&trace.path)),
            cigars: &trace.cigars,
        })
    }
}

impl View<'_> {
    fn cigar(&self, format: u32) -> Result<Text> {
        let style = match format {
            0 => CigarFormat::Extended,
            1 => CigarFormat::Standard,
            _ => return Err(Error::Options),
        };
        let path = match self.path.as_ref().ok_or(Error::NoPath)? {
            Path::Runs(r) => r.cigar(style),
            Path::Units(a) => a.cigar(style).ok_or(Error::NoPath)?,
        };
        let text = self.cigars[format as usize].get_or_init(|| format!("{path}\0"));
        Ok(Text {
            data: text.as_ptr().cast(),
            len: text.len() - 1,
        })
    }

    fn stats(&self) -> Result<Stats> {
        let stats = match self.path.as_ref().ok_or(Error::NoPath)? {
            Path::Runs(r) => r.stats(),
            Path::Units(a) => a.stats().ok_or(Error::NoPath)?,
        };
        Ok(Stats {
            matches: stats.matches,
            mismatches: stats.mismatches,
            insertions: stats.insertions,
            deletions: stats.deletions,
            insertion_runs: stats.insertion_runs,
            deletion_runs: stats.deletion_runs,
            aligned_columns: stats.aligned_columns(),
            gap_opens: stats.gap_opens(),
            identity: stats.identity().unwrap_or(f64::NAN),
            query_coverage: stats.query_coverage().unwrap_or(f64::NAN),
            target_coverage: stats.target_coverage(self.target_len).unwrap_or(f64::NAN),
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_results_count(results: *const Results) -> usize {
    // SAFETY: caller retains the handle while its length is read. No callbacks or allocations.
    unsafe { ffi::borrow(results) }.map_or(0, Results::len)
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_results_get(
    results: *const Results,
    index: usize,
    out: *mut Hit,
) -> Status {
    // SAFETY: caller holds a live immutable handle and distinct output storage.
    unsafe { ffi::output(out, || Ok(ffi::borrow(results)?.view(index)?.hit)) }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_results_cigar(
    results: *const Results,
    index: usize,
    format: u32,
    out: *mut Text,
) -> Status {
    // SAFETY: returned text borrows a stable OnceLock value until results_free.
    unsafe { ffi::output(out, || ffi::borrow(results)?.view(index)?.cigar(format)) }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_results_stats(
    results: *const Results,
    index: usize,
    out: *mut Stats,
) -> Status {
    // SAFETY: caller holds a live immutable handle and distinct output storage.
    unsafe { ffi::output(out, || ffi::borrow(results)?.view(index)?.stats()) }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_results_free(results: *mut Results) {
    // SAFETY: caller returns this owned handle once after all readers finish.
    unsafe { ffi::release(results) }
}
