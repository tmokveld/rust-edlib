use crate::input::{Sequence, equalities, iterable, sequence, sequences};
use crate::{overflow, pairwise::scores};
use pyo3::exceptions::{PyIndexError, PyMemoryError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use rust_edlib::{self as ed, AlignError, InfixQuery as RustQuery};
use self_cell::self_cell;
use std::ops::ControlFlow;
use std::sync::{PoisonError, RwLock};

type Endpoint = (usize, usize);
type BatchEndpoint = (usize, usize, usize);

// The native callbacks are synchronous. Collect without reacquiring Python
// per hit, and let the kernel stop immediately when the caller has enough.
struct Hits<T> {
    rows: Vec<T>,
    limit: usize,
}

impl<T> Hits<T> {
    fn collect(
        limit: Option<usize>,
        scan: impl FnOnce(&mut Self) -> Result<ControlFlow<()>, AlignError>,
    ) -> PyResult<Vec<T>> {
        let mut hits = Self {
            rows: Vec::new(),
            limit: limit.unwrap_or(usize::MAX),
        };
        if hits.limit > 0
            && scan(&mut hits).map_err(overflow)?.is_break()
            && hits.rows.len() < hits.limit
        {
            return Err(PyMemoryError::new_err("cannot allocate endpoint results"));
        }
        Ok(hits.rows)
    }

    fn push(&mut self, row: T) -> ControlFlow<()> {
        if self.rows.try_reserve(1).is_err() {
            return ControlFlow::Break(());
        }
        self.rows.push(row);
        if self.rows.len() == self.limit {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

// RustQuery borrows the bytes for its literal fast paths. Keep the owner and
// dependent together, with the dependency checked by the compiler. The query
// is dropped first; no borrowed reference can leave the cell.
self_cell!(
    struct Prepared {
        owner: Sequence,
        #[covariant]
        dependent: RustQuery,
    }
);

fn poisoned<T>(_: PoisonError<T>) -> PyErr {
    PyRuntimeError::new_err("prepared query workspace is poisoned")
}

/// Reusable infix masks for a query of any length. Distance calls can run
/// concurrently; endpoint calls reuse this query's scratch space exclusively.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct InfixQuery(RwLock<Prepared>);

#[pymethods]
impl InfixQuery {
    #[new]
    #[pyo3(signature = (query, *, additional_equalities=None))]
    fn new(
        query: Bound<'_, PyAny>,
        additional_equalities: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let py = query.py();
        let owner = Sequence::shared(query)?;
        let pairs = equalities(additional_equalities)?;
        let prepared = py
            .detach(|| Prepared::try_new(owner, |q| RustQuery::with_equalities(q.bytes(), &pairs)))
            .map_err(overflow)?;
        Ok(Self(RwLock::new(prepared)))
    }

    /// Minimum edit distance to a substring, or None above the cutoff.
    #[pyo3(signature = (target, *, max_distance=None))]
    fn distance(
        &self,
        target: &Bound<'_, PyAny>,
        max_distance: Option<usize>,
    ) -> PyResult<Option<usize>> {
        let t = sequence(target)?;
        target.py().detach(|| {
            let prepared = self.0.read().map_err(poisoned)?;
            prepared
                .borrow_dependent()
                .distance_at_most(t, max_distance.unwrap_or(usize::MAX))
                .map_err(overflow)
        })
    }

    /// Score independent targets in parallel using the same masks.
    #[pyo3(signature = (targets, *, max_distance=None))]
    fn distance_many(
        &self,
        targets: &Bound<'_, PyAny>,
        max_distance: Option<usize>,
    ) -> PyResult<Vec<Option<usize>>> {
        let items = sequences(targets)?;
        targets.py().detach(|| {
            let prepared = self.0.read().map_err(poisoned)?;
            let query = prepared.borrow_dependent();
            scores(&items, |t| {
                query.distance_at_most(t, max_distance.unwrap_or(usize::MAX))
            })
        })
    }

    /// List (exclusive end, score) in increasing order, including overlaps and nonoptimal hits.
    #[pyo3(signature = (target, *, max_distance, limit=None))]
    fn endpoints(
        &self,
        target: &Bound<'_, PyAny>,
        max_distance: usize,
        limit: Option<usize>,
    ) -> PyResult<Vec<Endpoint>> {
        let t = sequence(target)?;
        target.py().detach(|| {
            let mut prepared = self.0.write().map_err(poisoned)?;
            prepared.with_dependent_mut(|_, query| {
                Hits::collect(limit, |hits| {
                    query.endpoints_at_most(t, max_distance, |end, score| hits.push((end, score)))
                })
            })
        })
    }
}

/// Penalties for either edge of a short-query batch. Each overhang of r bytes
/// costs floor(r * cost) in single precision, independently at the two edges.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct ShortOverhang {
    #[pyo3(get)]
    query_len: usize,
    edge: ed::ShortOverhang,
}

#[pymethods]
impl ShortOverhang {
    #[new]
    #[pyo3(signature = (query_len, *, cost, max_overhang=None))]
    fn new(query_len: usize, cost: f64, max_overhang: Option<usize>) -> PyResult<Self> {
        // Check before narrowing: rounding to f32 can hide out-of-range inputs.
        if !(0.0..=1.0).contains(&cost) {
            return Err(PyValueError::new_err(
                "cost must be finite and between 0 and 1",
            ));
        }
        let edge = ed::ShortOverhang::new(query_len, cost as f32, max_overhang)
            .ok_or_else(|| PyValueError::new_err("query_len must be between 1 and 64"))?;
        Ok(Self { query_len, edge })
    }
}

/// Prepared batch of nonempty equal-width queries of at most 64 bytes.
/// Ends increase within each query; different queries can interleave.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct ShortInfixBatch {
    batch: ed::ShortInfixBatch,
    count: usize,
}

#[pymethods]
impl ShortInfixBatch {
    #[new]
    #[pyo3(signature = (queries, *, additional_equalities=None))]
    fn new(
        queries: &Bound<'_, PyAny>,
        additional_equalities: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let pairs = equalities(additional_equalities)?;
        let mut items: Vec<Sequence> = Vec::new();
        for (i, item) in iterable(queries)?.enumerate() {
            let query = Sequence::item(item?, i as u64, "")?;
            let width = query.bytes().len();
            if let Some(first) = items.first() {
                if width != first.bytes().len() {
                    return Err(PyValueError::new_err(format!(
                        "item {i}: all queries must have the same length"
                    )));
                }
            } else if !(1..=64).contains(&width) {
                return Err(PyValueError::new_err(
                    "item 0: query length must be between 1 and 64",
                ));
            }
            items.push(query);
        }
        if items.is_empty() {
            return Err(PyValueError::new_err("expected at least one query"));
        }
        queries.py().detach(|| {
            let views: Vec<_> = items.iter().map(Sequence::bytes).collect();
            let batch = ed::ShortInfixBatch::with_equalities(&views, &pairs)
                .ok_or_else(|| PyMemoryError::new_err("cannot allocate short-query masks"))?;
            Ok(Self {
                batch,
                count: views.len(),
            })
        })
    }

    fn __len__(&self) -> usize {
        self.count
    }

    /// Length in bytes of each prepared query.
    #[getter]
    fn query_len(&self) -> usize {
        self.batch.query_len()
    }

    /// List (query index, exclusive end, score) for every end within the cutoff.
    #[pyo3(signature = (target, *, max_distance, limit=None))]
    fn endpoints(
        &self,
        target: &Bound<'_, PyAny>,
        max_distance: usize,
        limit: Option<usize>,
    ) -> PyResult<Vec<BatchEndpoint>> {
        let t = sequence(target)?;
        target.py().detach(|| {
            Hits::collect(limit, |hits| {
                self.batch
                    .endpoints_at_most(t, max_distance, |i, end, score| hits.push((i, end, score)))
            })
        })
    }

    /// List (exclusive end, score) for one zero-based query index.
    #[pyo3(signature = (index, target, *, max_distance, limit=None))]
    fn query_endpoints(
        &self,
        index: isize,
        target: &Bound<'_, PyAny>,
        max_distance: usize,
        limit: Option<usize>,
    ) -> PyResult<Vec<Endpoint>> {
        if index < 0 || index as usize >= self.count {
            return Err(PyIndexError::new_err("query index out of range"));
        }
        let t = sequence(target)?;
        target.py().detach(|| {
            Hits::collect(limit, |hits| {
                self.batch
                    .query_endpoints_at_most(index as usize, t, max_distance, |end, score| {
                        hits.push((end, score))
                    })
            })
        })
    }

    /// List real ends from 1 through query_len + max_distance, allowing left overhang.
    #[pyo3(signature = (target, overhang, *, max_distance, limit=None))]
    fn overhang_prefix(
        &self,
        target: &Bound<'_, PyAny>,
        overhang: &ShortOverhang,
        max_distance: usize,
        limit: Option<usize>,
    ) -> PyResult<Vec<BatchEndpoint>> {
        self.overhang(target, overhang, max_distance, limit, false)
    }

    /// List virtual ends beyond the target, allowing overhang at both edges.
    #[pyo3(signature = (target, overhang, *, max_distance, limit=None))]
    fn overhang_suffix(
        &self,
        target: &Bound<'_, PyAny>,
        overhang: &ShortOverhang,
        max_distance: usize,
        limit: Option<usize>,
    ) -> PyResult<Vec<BatchEndpoint>> {
        self.overhang(target, overhang, max_distance, limit, true)
    }
}

impl ShortInfixBatch {
    fn overhang(
        &self,
        target: &Bound<'_, PyAny>,
        overhang: &ShortOverhang,
        k: usize,
        limit: Option<usize>,
        suffix: bool,
    ) -> PyResult<Vec<BatchEndpoint>> {
        if overhang.query_len != self.query_len() {
            return Err(PyValueError::new_err(
                "overhang query_len must match the batch",
            ));
        }
        let t = sequence(target)?;
        target.py().detach(|| {
            Hits::collect(limit, |hits| {
                let visit = |i, end, score| hits.push((i, end, score));
                if suffix {
                    self.batch
                        .overhang_suffix_at_most(t, k, &overhang.edge, visit)
                } else {
                    self.batch
                        .overhang_prefix_at_most(t, k, &overhang.edge, visit)
                }
            })
        })
    }
}
