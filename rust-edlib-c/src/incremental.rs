use crate::ffi::{self, Bytes};
use crate::{Error, Status};
use rust_edlib::{IncrementalGlobal, IncrementalGlobalState};
use std::sync::{Arc, RwLock};

type Prepared = Arc<IncrementalGlobal>;
type State = RwLock<IncrementalGlobalState<'static>>;

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_new(
    queries: *const Bytes,
    count: usize,
    out: *mut *mut Prepared,
) -> Status {
    // SAFETY: the caller lends the descriptors and bytes until compilation
    // completes and provides an exclusive handle slot.
    unsafe {
        ffi::handle(out, || {
            let queries = ffi::views(queries, count)?;
            Ok(Arc::new(IncrementalGlobal::new(&queries)?))
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_free(prepared: *mut Prepared) {
    // SAFETY: the caller returns the handle after all starts finish.
    unsafe { ffi::release(prepared) }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_start(
    prepared: *const Prepared,
    out: *mut *mut State,
) -> Status {
    // SAFETY: prepared lives through this call. The new state holds its own
    // share of the masks and is returned in a fresh handle slot.
    unsafe {
        ffi::handle(out, || {
            Ok(RwLock::new(ffi::borrow(prepared)?.start_shared()?))
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_state_free(state: *mut State) {
    // SAFETY: the caller returns the handle after all other calls finish.
    unsafe { ffi::release(state) }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_push(state: *mut State, byte: u8) -> Status {
    ffi::guard(|| {
        // SAFETY: the caller keeps the handle live; the lock guards mutation.
        let state = unsafe { ffi::borrow(state)? };
        state.try_write()?.push(byte)?;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_extend(
    state: *mut State,
    bytes: Bytes,
) -> Status {
    ffi::guard(|| {
        // SAFETY: the caller lends both the handle and bytes through return.
        let (state, bytes) = unsafe { (ffi::borrow(state)?, bytes.view()?) };
        state.try_write()?.extend(bytes)?;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_distances(
    state: *const State,
    out: *mut usize,
    count: usize,
) -> Status {
    ffi::guard(|| {
        // SAFETY: the caller keeps the handle live until the copy finishes.
        let state = unsafe { ffi::borrow(state)? }.try_read()?;
        let scores = state.distances();
        if count == 0 && scores.is_empty() {
            return Ok(());
        }
        ffi::check(out, count)?;
        if count != scores.len() {
            return Err(Error::Argument);
        }
        // SAFETY: count matches the locked slice. The checked destination is
        // disjoint writable storage and need not be initialized.
        unsafe { scores.as_ptr().copy_to_nonoverlapping(out, count) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_clone(
    source: *const State,
    out: *mut *mut State,
) -> Status {
    // SAFETY: source remains live; out is a disjoint fresh handle slot.
    unsafe {
        ffi::handle(out, || {
            let source = ffi::borrow(source)?.try_read()?;
            Ok(RwLock::new(source.clone()))
        })
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_edlib_incremental_clone_from(
    destination: *mut State,
    source: *const State,
) -> Status {
    ffi::guard(|| {
        // SAFETY: both handles remain live. Borrow only shared references to
        // the locks, even if the caller passes the same handle twice.
        let (destination, source) = unsafe { (ffi::borrow(destination)?, ffi::borrow(source)?) };
        if !std::ptr::eq(destination, source) {
            // Never wait with one lock held, including for opposite-direction copies.
            let source = source.try_read()?;
            destination.try_write()?.clone_from(&source);
        }
        Ok(())
    })
}
