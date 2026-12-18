//! rust-edlib ABI 1. The C contract lives in include/rust_edlib.h. All
//! foreign discriminants are integers, never Rust enums or bools.
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

#[cfg(panic = "abort")]
compile_error!("rust-edlib-c requires panic=unwind to contain panics at the C boundary");
#[cfg(not(target_pointer_width = "64"))]
compile_error!("rust-edlib ABI 1 supports 64-bit targets");

mod abi_v1;
mod batch;
#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;
mod ffi;
mod incremental;
mod pair;
mod results;
mod search;
#[cfg(test)]
mod tests;

use std::ffi::{CStr, c_char};
use std::sync::TryLockError;

type Status = i32;
type Result<T, E = Error> = std::result::Result<T, E>;
const OK: Status = 0;

macro_rules! statuses {
    ($($name:ident = $value:literal => $message:literal,)+) => {
        #[derive(Clone, Copy, Debug)]
        #[repr(i32)]
        enum Error {
            $($name = $value,)+
        }

        fn message(status: Status) -> &'static CStr {
            match status {
                OK => c"success",
                $($value => $message,)+
                _ => c"unknown rust-edlib status",
            }
        }
    };
}

statuses! {
    Miss = 1 => c"optimum outside cutoff",
    Stopped = 2 => c"stopped by visitor",
    Argument = -1 => c"null or misaligned argument, or incorrect output count",
    Options = -2 => c"invalid options, task, format or overhang cost",
    Overflow = -3 => c"dimensions or required storage exceed limits",
    Pattern = -4 => c"empty batch, invalid or mismatched query width",
    Index = -5 => c"index out of range",
    Panic = -6 => c"internal panic",
    NoPath = -7 => c"no path for this result",
    Busy = -8 => c"handle is in use",
}

impl<T> From<TryLockError<T>> for Error {
    fn from(error: TryLockError<T>) -> Self {
        match error {
            TryLockError::WouldBlock => Self::Busy,
            TryLockError::Poisoned(_) => Self::Panic,
        }
    }
}

impl From<rust_edlib::AlignError> for Error {
    fn from(error: rust_edlib::AlignError) -> Self {
        match error {
            rust_edlib::AlignError::InputTooLong => Self::Overflow,
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rust_edlib_abi_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
extern "C" fn rust_edlib_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[unsafe(no_mangle)]
extern "C" fn rust_edlib_status_message(status: Status) -> *const c_char {
    message(status).as_ptr()
}
