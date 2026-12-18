//! Python keeps immutable inputs alive. Detached calls and Rayon workers borrow
//! byte slices only; every result owns its data.
#![forbid(unsafe_code)]

mod batch;
mod incremental;
mod input;
mod pairwise;
mod result;
mod search;
mod stream;

use pyo3::exceptions::{PyOverflowError, PyRuntimeError};
use pyo3::prelude::*;
use rust_edlib::AlignError;
use std::sync::PoisonError;

fn overflow(error: AlignError) -> PyErr {
    PyOverflowError::new_err(error.to_string())
}

fn poisoned<T>(_: PoisonError<T>) -> PyErr {
    PyRuntimeError::new_err("prepared query workspace is poisoned")
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_class::<result::Location>()?;
    m.add_class::<result::Alignment>()?;
    m.add_class::<result::AlignmentStats>()?;
    m.add_class::<result::OptimalAlignments>()?;
    m.add_class::<incremental::IncrementalGlobal>()?;
    m.add_class::<incremental::IncrementalGlobalState>()?;
    m.add_class::<search::InfixQuery>()?;
    m.add_class::<search::ShortInfixBatch>()?;
    m.add_class::<search::ShortOverhang>()?;
    m.add_function(wrap_pyfunction!(pairwise::distance, m)?)?;
    m.add_function(wrap_pyfunction!(pairwise::locate, m)?)?;
    m.add_function(wrap_pyfunction!(pairwise::align, m)?)?;
    m.add_function(wrap_pyfunction!(pairwise::align_all, m)?)?;
    m.add_function(wrap_pyfunction!(pairwise::distance_many, m)?)?;
    m.add_function(wrap_pyfunction!(pairwise::align_many, m)?)?;
    m.add_function(wrap_pyfunction!(stream::distance_iter, m)?)?;
    m.add_function(wrap_pyfunction!(stream::align_iter, m)?)?;
    Ok(())
}
