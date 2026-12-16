//! Caller storage is borrowed only inside the exporting call. These checks
//! establish pointer shape, not provenance, lifetime, aliasing or allocation
//! extent. See include/rust_edlib.h. Adapted from Bitfront's MIT C adapter.
use crate::{Error, OK, Result, Status};
use rust_edlib::EqualityPair;
use std::mem::MaybeUninit;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::{ptr, slice};

pub(crate) fn guard(run: impl FnOnce() -> Result<()>) -> Status {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => OK,
        Ok(Err(error)) => error as Status,
        Err(payload) => {
            // A panic payload can have a panicking destructor. Never unwind
            // through C, even when destroying the original payload fails.
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(secondary);
            }
            Error::Panic as Status
        }
    }
}

pub(crate) fn check<T>(p: *const T, len: usize) -> Result<()> {
    if len > isize::MAX as usize / size_of::<T>()
        || p.addr().checked_add(len * size_of::<T>()).is_none()
    {
        return Err(Error::Overflow);
    }
    if p.is_null() || !p.is_aligned() {
        return Err(Error::Argument);
    }
    Ok(())
}

pub(crate) unsafe fn borrow<'a, T>(p: *const T) -> Result<&'a T> {
    check(p, 1)?;
    // SAFETY: shape checked; caller holds a live T through this call.
    Ok(unsafe { &*p })
}

unsafe fn array<'a, T>(p: *const T, len: usize) -> Result<&'a [T]> {
    if len == 0 {
        return Ok(&[]);
    }
    check(p, len)?;
    // SAFETY: caller guarantees one initialized allocation for the checked range.
    Ok(unsafe { slice::from_raw_parts(p, len) })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Bytes {
    pub data: *const u8,
    pub len: usize,
}

impl Bytes {
    pub unsafe fn view<'a>(self) -> Result<&'a [u8]> {
        // SAFETY: the descriptor borrows its byte buffer through return.
        unsafe { array(self.data, self.len) }
    }
}

pub(crate) fn buffer<T>(count: usize) -> Result<Vec<T>> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(count)
        .map_err(|_| Error::Overflow)?;
    Ok(items)
}

pub(crate) unsafe fn views<'a>(p: *const Bytes, count: usize) -> Result<Vec<&'a [u8]>> {
    // SAFETY: the descriptor array and nested buffers live through the call.
    let records = unsafe { array(p, count)? };
    let mut views = buffer(count)?;
    for record in records {
        // SAFETY: each nested buffer's shape is checked independently.
        views.push(unsafe { record.view()? });
    }
    Ok(views)
}

#[repr(C)]
pub(crate) struct Equality {
    pub first: u8,
    pub second: u8,
}

pub(crate) unsafe fn pairs(p: *const Equality, count: usize) -> Result<Vec<EqualityPair>> {
    // SAFETY: pairs are initialized for the call. Don't assume the Rust
    // library's private field layout matches a C record.
    let input = unsafe { array(p, count)? };
    let mut pairs = buffer(count)?;
    pairs.extend(input.iter().map(|p| EqualityPair::new(p.first, p.second)));
    Ok(pairs)
}

pub(crate) unsafe fn output<T>(out: *mut T, run: impl FnOnce() -> Result<T>) -> Status {
    guard(|| {
        check(out, 1)?;
        let value = run()?;
        // SAFETY: exclusive, writable and potentially uninitialized output.
        unsafe { out.write(value) };
        Ok(())
    })
}

pub(crate) unsafe fn outputs<'a, T>(out: *mut T, n: usize) -> Result<&'a mut [MaybeUninit<T>]> {
    if n == 0 {
        return Ok(&mut []);
    }
    check(out, n)?;
    // SAFETY: disjoint caller storage. Never read uninitialized output slots.
    Ok(unsafe { slice::from_raw_parts_mut(out.cast(), n) })
}

pub(crate) unsafe fn handle<T>(out: *mut *mut T, run: impl FnOnce() -> Result<T>) -> Status {
    guard(|| {
        check(out, 1)?;
        // SAFETY: caller supplied an exclusive fresh handle slot.
        unsafe { out.write(ptr::null_mut()) };
        let value = Box::new(run()?);
        // SAFETY: transfer only after all fallible work has completed.
        unsafe { out.write(Box::into_raw(value)) };
        Ok(())
    })
}

pub(crate) unsafe fn release<T>(p: *mut T) {
    if !p.is_null() {
        guard(|| {
            check(p, 1)?;
            // SAFETY: caller returns the unique Box once, after all use ends.
            drop(unsafe { Box::from_raw(p) });
            Ok(())
        });
    }
}
