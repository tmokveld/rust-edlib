use crate::input::{Sequence, sequence, sequences, symbol};
use crate::{overflow, poisoned};
use pyo3::prelude::*;
use rust_edlib as ed;
use std::ptr;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Prepare literal queries for global edit distance to a growing target.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct IncrementalGlobal(Arc<ed::IncrementalGlobal>);

#[pymethods]
impl IncrementalGlobal {
    #[new]
    fn new(queries: &Bound<'_, PyAny>) -> PyResult<Self> {
        let items = sequences(queries)?;
        queries.py().detach(|| {
            let views: Vec<_> = items.iter().map(Sequence::bytes).collect();
            let prepared = ed::IncrementalGlobal::new(&views).map_err(overflow)?;
            Ok(Self(Arc::new(prepared)))
        })
    }

    /// Start an independent state at the empty target.
    fn start(&self, py: Python<'_>) -> PyResult<IncrementalGlobalState> {
        let state = py.detach(|| self.0.start_shared()).map_err(overflow)?;
        Ok(IncrementalGlobalState(RwLock::new(state)))
    }
}

type State = ed::IncrementalGlobalState<'static>;

/// A growing target, created by IncrementalGlobal.start() or state.clone().
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct IncrementalGlobalState(RwLock<State>);

// Only block inside detach, dropping the guard before reattaching can run
// Python finalizers. Uncontended push and distances need no GIL round trip.
impl IncrementalGlobalState {
    fn read(&self) -> PyResult<RwLockReadGuard<'_, State>> {
        self.0.read().map_err(poisoned)
    }

    fn write(&self) -> PyResult<RwLockWriteGuard<'_, State>> {
        self.0.write().map_err(poisoned)
    }
}

#[pymethods]
impl IncrementalGlobalState {
    /// Append an integer from 0 to 255, a one-byte bytes object or one ASCII character.
    fn push(&self, byte: &Bound<'_, PyAny>) -> PyResult<()> {
        let value = symbol(byte)?;
        if let Ok(mut state) = self.0.try_write() {
            return state.push(value).map_err(overflow);
        }
        byte.py()
            .detach(|| self.write()?.push(value).map_err(overflow))
    }

    /// Append all bytes of a bytes object or ASCII string in order.
    fn extend(&self, chunk: &Bound<'_, PyAny>) -> PyResult<()> {
        let bytes = sequence(chunk)?;
        chunk
            .py()
            .detach(|| self.write()?.extend(bytes).map_err(overflow))
    }

    /// Snapshot the global distances to the entire target so far, in query order.
    fn distances(&self, py: Python<'_>) -> PyResult<Vec<usize>> {
        // Python list allocation can run callbacks. Snapshot before converting.
        if let Ok(state) = self.0.try_read() {
            return Ok(state.distances().to_vec());
        }
        py.detach(|| Ok(self.read()?.distances().to_vec()))
    }

    /// Branch at the current target prefix, sharing only the prepared queries.
    fn clone(&self, py: Python<'_>) -> PyResult<Self> {
        py.detach(|| Ok(Self(RwLock::new(self.read()?.clone()))))
    }

    /// Adopt another state's queries and prefix, reusing this state's storage.
    fn clone_from(&self, py: Python<'_>, other: &Self) -> PyResult<()> {
        if ptr::eq(self, other) {
            return Ok(());
        }
        py.detach(|| {
            // Reciprocal copies must acquire both locks in the same order.
            let (mut dest, source) = if ptr::from_ref(self) < ptr::from_ref(other) {
                (self.write()?, other.read()?)
            } else {
                let source = other.read()?;
                (self.write()?, source)
            };
            dest.clone_from(&source);
            Ok(())
        })
    }
}
