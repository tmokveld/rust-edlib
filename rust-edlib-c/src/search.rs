use crate::batch::{self, ScoreResult};
use crate::ffi::{self, Bytes, Equality};
use crate::{Error, Result, Status};
use rust_edlib::{InfixQuery, ShortInfixBatch, ShortOverhang};
use self_cell::self_cell;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::{RwLock, TryLockError};

// The exact-search shortcut borrows the original bytes. Own them inside
// the handle, and let self_cell enforce drop order and the borrow lifetime.
self_cell!(
    struct Prepared {
        owner: Vec<u8>,
        #[covariant]
        dependent: InfixQuery,
    }
);

pub(crate) struct Infix(RwLock<Prepared>);

fn lock_error<T>(error: TryLockError<T>) -> Error {
    match error {
        TryLockError::WouldBlock => Error::Busy,
        TryLockError::Poisoned(_) => Error::Panic,
    }
}

type Visitor = Option<unsafe extern "C" fn(*mut c_void, usize, usize, usize) -> i32>;

unsafe fn callback(
    visit: Visitor,
    context: *mut c_void,
) -> Result<impl FnMut(usize, usize, usize) -> ControlFlow<()>> {
    let visit = visit.ok_or(Error::Argument)?;
    Ok(move |index, end, score| {
        // SAFETY: the caller provides a valid function/context pair that
        // returns normally. Never invoked asynchronously or after return.
        if unsafe { visit(context, index, end, score) } == 0 {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    })
}

fn finish(flow: ControlFlow<()>) -> Result<()> {
    match flow {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(Error::Stopped),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_infix_new(
    query: Bytes,
    equalities: *const Equality,
    equality_count: usize,
    out: *mut *mut Infix,
) -> Status {
    // SAFETY: the buffers are borrowed only while constructing the owned query.
    unsafe {
        ffi::handle(out, || {
            let q = query.view()?;
            let pairs = ffi::pairs(equalities, equality_count)?;
            let mut owner = ffi::buffer(q.len())?;
            owner.extend_from_slice(q);
            let prepared = Prepared::try_new(owner, |q| InfixQuery::with_equalities(q, &pairs))?;
            Ok(Infix(RwLock::new(prepared)))
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_infix_free(query: *mut Infix) {
    // SAFETY: the caller returns ownership after all readers and visitors finish.
    unsafe { ffi::release(query) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_infix_score(
    query: *const Infix,
    target: Bytes,
    cutoff: usize,
    out: *mut usize,
) -> Status {
    // SAFETY: query and target remain live; out is exclusive and disjoint.
    unsafe {
        ffi::output(out, || {
            let prepared = ffi::borrow(query)?.0.try_read().map_err(lock_error)?;
            prepared
                .borrow_dependent()
                .distance_at_most(target.view()?, cutoff)?
                .ok_or(Error::Miss)
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_infix_score_many(
    query: *const Infix,
    targets: *const Bytes,
    count: usize,
    cutoff: usize,
    out: *mut ScoreResult,
) -> Status {
    ffi::guard(|| {
        // SAFETY: caller lends the handle and all inputs through the joined
        // batch. Workers write to separate, checked output slots.
        let (query, out, targets) = unsafe {
            (
                ffi::borrow(query)?,
                ffi::outputs(out, count)?,
                ffi::views(targets, count)?,
            )
        };
        let prepared = query.0.try_read().map_err(lock_error)?;
        let q = prepared.borrow_dependent();
        batch::scores(&targets, out, |t| Ok(q.distance_at_most(t, cutoff)?))
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_infix_endpoints(
    query: *mut Infix,
    target: Bytes,
    cutoff: usize,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    ffi::guard(|| {
        // SAFETY: caller retains the handle, target and callback through the scan.
        let (q, t, mut emit) = unsafe {
            (
                ffi::borrow(query)?,
                target.view()?,
                callback(visit, context)?,
            )
        };
        // Never wait for the lock: the visitor may reenter on this same handle.
        let mut prepared = q.0.try_write().map_err(lock_error)?;
        finish(prepared.with_dependent_mut(|_, query| {
            query.endpoints_at_most(t, cutoff, |end, score| emit(0, end, score))
        })?)
    })
}

struct ShortBatch {
    batch: ShortInfixBatch,
    count: usize,
}

struct Edge {
    width: usize,
    edge: ShortOverhang,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_short_batch_new(
    queries: *const Bytes,
    count: usize,
    equalities: *const Equality,
    equality_count: usize,
    out: *mut *mut ShortBatch,
) -> Status {
    // SAFETY: descriptor and equality arrays are borrowed only for compilation.
    unsafe {
        ffi::handle(out, || {
            let queries = ffi::views(queries, count)?;
            let width = queries.first().ok_or(Error::Pattern)?.len();
            if !(1..=64).contains(&width) || queries.iter().any(|q| q.len() != width) {
                return Err(Error::Pattern);
            }
            let pairs = ffi::pairs(equalities, equality_count)?;
            let batch =
                ShortInfixBatch::with_equalities(&queries, &pairs).ok_or(Error::Overflow)?;
            Ok(ShortBatch { batch, count })
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_short_batch_free(batch: *mut ShortBatch) {
    // SAFETY: caller returns the unique handle after all scans finish.
    unsafe { ffi::release(batch) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_short_endpoints(
    batch: *const ShortBatch,
    target: Bytes,
    cutoff: usize,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    ffi::guard(|| {
        // SAFETY: handle, target and callback are live through this synchronous call.
        let (b, t, emit) = unsafe {
            (
                ffi::borrow(batch)?,
                target.view()?,
                callback(visit, context)?,
            )
        };
        finish(b.batch.endpoints_at_most(t, cutoff, emit)?)
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_short_query_endpoints(
    batch: *const ShortBatch,
    index: usize,
    target: Bytes,
    cutoff: usize,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    ffi::guard(|| {
        // SAFETY: handle, target and callback are live through this synchronous call.
        let (b, t, mut emit) = unsafe {
            (
                ffi::borrow(batch)?,
                target.view()?,
                callback(visit, context)?,
            )
        };
        if index >= b.count {
            return Err(Error::Index);
        }
        finish(
            b.batch
                .query_endpoints_at_most(index, t, cutoff, |end, score| emit(index, end, score))?,
        )
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_overhang_new(
    width: usize,
    cost: f32,
    max_overhang: usize,
    out: *mut *mut Edge,
) -> Status {
    // SAFETY: caller supplied a fresh slot. The edge owns all its parameters.
    unsafe {
        ffi::handle(out, || {
            if !(1..=64).contains(&width) {
                return Err(Error::Pattern);
            }
            let edge = ShortOverhang::new(width, cost, Some(max_overhang)).ok_or(Error::Options)?;
            Ok(Edge { width, edge })
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_overhang_free(edge: *mut Edge) {
    // SAFETY: caller returns ownership after the last scan.
    unsafe { ffi::release(edge) }
}

unsafe fn overhang<const SUFFIX: bool>(
    batch: *const ShortBatch,
    target: Bytes,
    cutoff: usize,
    edge: *const Edge,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    ffi::guard(|| {
        // SAFETY: both immutable handles, input and callback live through the scan.
        let (b, t, edge, emit) = unsafe {
            (
                ffi::borrow(batch)?,
                target.view()?,
                ffi::borrow(edge)?,
                callback(visit, context)?,
            )
        };
        if b.batch.query_len() != edge.width {
            return Err(Error::Pattern);
        }
        finish(if SUFFIX {
            b.batch
                .overhang_suffix_at_most(t, cutoff, &edge.edge, emit)?
        } else {
            b.batch
                .overhang_prefix_at_most(t, cutoff, &edge.edge, emit)?
        })
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_overhang_prefix(
    batch: *const ShortBatch,
    target: Bytes,
    cutoff: usize,
    edge: *const Edge,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    // SAFETY: forward the caller's handle, input and visitor contract unchanged.
    unsafe { overhang::<false>(batch, target, cutoff, edge, visit, context) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rust_edlib_overhang_suffix(
    batch: *const ShortBatch,
    target: Bytes,
    cutoff: usize,
    edge: *const Edge,
    visit: Visitor,
    context: *mut c_void,
) -> Status {
    // SAFETY: forward the caller's handle, input and visitor contract unchanged.
    unsafe { overhang::<true>(batch, target, cutoff, edge, visit, context) }
}
