use crate::batch::{self, ScoreResult};
use crate::ffi::{self, Bytes, Equality};
use crate::results::{Location, Results, Trace};
use crate::{Error, Result, Status};
use rust_edlib::{self as ed, AlignConfig, AlignmentMode as Mode, AlignmentTask, EqualityPair};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Options {
    pub struct_size: u32,
    pub mode: u32,
    pub has_cutoff: u32,
    pub has_hint: u32,
    pub cutoff: usize,
    pub hint: usize,
    pub equalities: *const Equality,
    pub equality_count: usize,
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_options_init(out: *mut Options, size: usize) -> Status {
    ffi::guard(|| {
        ffi::check(out.cast::<u8>(), size)?;
        if size < size_of::<Options>() {
            return Err(Error::Options);
        }
        ffi::check(out, 1)?;
        // SAFETY: the caller provides size writable bytes. Write only the
        // supported prefix, leaving any later extension untouched.
        unsafe {
            out.write(Options {
                struct_size: size_of::<Options>() as u32,
                ..Options::default()
            });
        }
        Ok(())
    })
}

struct Plan {
    mode: Mode,
    cutoff: Option<usize>,
    hint: Option<usize>,
    pairs: Vec<EqualityPair>,
}

impl Plan {
    unsafe fn read(ptr: *const Options, score_only: bool) -> Result<Self> {
        let o = if ptr.is_null() {
            Options::default()
        } else {
            ffi::check(ptr, 1)?;
            // SAFETY: read just the leading size before accessing the v1 prefix.
            if unsafe { ptr.cast::<u32>().read() } < size_of::<Options>() as u32 {
                return Err(Error::Options);
            }
            // SAFETY: the initialized prefix fits. Do not read future tails.
            unsafe { ptr.read() }
        };
        let mode = match o.mode {
            0 => Mode::Global,
            1 => Mode::Prefix,
            2 => Mode::Suffix,
            3 => Mode::Infix,
            _ => return Err(Error::Options),
        };
        if o.has_cutoff > 1 || o.has_hint > 1 {
            return Err(Error::Options);
        }
        let cutoff = (o.has_cutoff == 1).then_some(o.cutoff);
        let hint = (o.has_hint == 1).then_some(o.hint);
        if hint.is_some()
            && (!score_only || mode != Mode::Global || cutoff.is_some() || o.equality_count != 0)
        {
            return Err(Error::Options);
        }
        // SAFETY: the options borrow this initialized array through return.
        let pairs = unsafe { ffi::pairs(o.equalities, o.equality_count)? };
        Ok(Self {
            mode,
            cutoff,
            hint,
            pairs,
        })
    }

    fn score(&self, q: &[u8], t: &[u8]) -> Result<Option<usize>> {
        Ok(match self.hint {
            Some(hint) => Some(ed::distance_with_hint(q, t, hint)?),
            None => ed::score(q, t, self.mode, self.cutoff, &self.pairs)?,
        })
    }

    fn trace(&self, q: &[u8], t: &[u8]) -> Result<Option<Trace>> {
        Ok(ed::align_runs(q, t, self.mode, self.cutoff, &self.pairs)?
            .map(|path| Trace::new(path, t.len())))
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_score(
    query: Bytes,
    target: Bytes,
    options: *const Options,
    out: *mut usize,
) -> Status {
    // SAFETY: both inputs and options are borrowed; the output is exclusive.
    unsafe {
        ffi::output(out, || {
            let (q, t) = (query.view()?, target.view()?);
            if options.is_null() {
                return Ok(ed::distance(q, t)?);
            }
            Plan::read(options, true)?.score(q, t)?.ok_or(Error::Miss)
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_locate(
    query: Bytes,
    target: Bytes,
    options: *const Options,
    out: *mut Location,
) -> Status {
    // SAFETY: borrowed buffers remain live and disjoint from the output.
    unsafe {
        ffi::output(out, || {
            let plan = Plan::read(options, false)?;
            let (q, t) = (query.view()?, target.view()?);
            let hit = ed::locate(q, t, plan.mode, plan.cutoff, &plan.pairs)?.ok_or(Error::Miss)?;
            Ok(Location::new(hit.score, q.len(), hit.target))
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_align(
    query: Bytes,
    target: Bytes,
    options: *const Options,
    out: *mut *mut Results,
) -> Status {
    // SAFETY: caller lends inputs through return and provides a fresh slot.
    unsafe {
        ffi::handle(out, || {
            let plan = Plan::read(options, false)?;
            let q = query.view()?;
            let trace = plan.trace(q, target.view()?)?.ok_or(Error::Miss)?;
            Ok(Results::one(q.len(), trace))
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_align_all(
    query: Bytes,
    target: Bytes,
    options: *const Options,
    task: u32,
    out: *mut *mut Results,
) -> Status {
    // SAFETY: all input views are scoped to this call. The report owns its data.
    unsafe {
        ffi::handle(out, || {
            let task = match task {
                0 => AlignmentTask::Distance,
                1 => AlignmentTask::Locations,
                2 => AlignmentTask::Path,
                _ => return Err(Error::Options),
            };
            let plan = Plan::read(options, false)?;
            let config = AlignConfig {
                mode: plan.mode,
                task,
                max_distance: plan.cutoff,
                additional_equalities: &plan.pairs,
            };
            let (q, t) = (query.view()?, target.view()?);
            Results::report(q.len(), t.len(), ed::align(q, t, &config)?)
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_score_many(
    query: Bytes,
    targets: *const Bytes,
    count: usize,
    options: *const Options,
    out: *mut ScoreResult,
) -> Status {
    ffi::guard(|| {
        // SAFETY: exclusive slots, and immutable descriptors and buffers until
        // all workers finish. Only checked Rust slices reach the pool.
        let (out, plan, q, targets) = unsafe {
            (
                ffi::outputs(out, count)?,
                Plan::read(options, true)?,
                query.view()?,
                ffi::views(targets, count)?,
            )
        };
        let k = plan.cutoff.unwrap_or(q.len());
        if plan.mode == Mode::Infix
            && let Some(prepared) =
                ed::InfixQuery::for_batch(q, targets.iter().map(|t| t.len()), k, &plan.pairs)?
        {
            return batch::scores(&targets, out, |t| Ok(prepared.distance_at_most(t, k)?));
        }
        batch::scores(&targets, out, |t| plan.score(q, t))
    })
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_align_many(
    query: Bytes,
    targets: *const Bytes,
    count: usize,
    options: *const Options,
    out: *mut *mut Results,
) -> Status {
    // SAFETY: only checked input slices cross threads. All workers join before
    // returning ownership; partial paths are dropped on error or panic.
    unsafe {
        ffi::handle(out, || {
            let plan = Plan::read(options, false)?;
            let (q, targets) = (query.view()?, ffi::views(targets, count)?);
            let mut traces = ffi::buffer(count)?;
            traces.resize_with(count, || None);
            batch::fill(&targets, &mut traces, |t, slot| {
                *slot = plan.trace(q, t)?;
                Ok(())
            })?;
            Ok(Results::many(q.len(), traces))
        })
    }
}
