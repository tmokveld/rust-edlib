//! Synchronous pulls: Python owns the source, one batch owns the input buffers,
//! and only native results survive until the next pull.
use crate::batch;
use crate::input::{Sequence, iterable, unpack};
use crate::pairwise::{Options, item_error};
use crate::result::Alignment;
use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyBaseException, PyOverflowError, PyValueError};
use pyo3::prelude::*;
use pyo3::pyclass::{PyTraverseError, PyVisit};
use pyo3::types::PyIterator;
use rust_edlib::AlignError;
use std::vec::IntoIter;

type Rows<T> = IntoIter<Result<Option<T>, AlignError>>;

enum Results {
    Scores(Rows<usize>),
    Paths(Rows<Alignment>),
}

impl Results {
    fn fill<'a, T: Sync + 'a>(
        &mut self,
        options: &Options,
        records: &'a [T],
        pair: impl Fn(&'a T) -> (&'a [u8], &'a [u8]) + Sync,
    ) {
        match self {
            Self::Scores(rows) => {
                *rows = batch::map(records, |record| {
                    let (q, t) = pair(record);
                    options.score(q, t)
                })
                .into_iter();
            }
            Self::Paths(rows) => {
                *rows = batch::map(records, |record| {
                    let (q, t) = pair(record);
                    options.trace(q, t)
                })
                .into_iter();
            }
        }
    }

    fn next<'py>(&mut self, py: Python<'py>, end: u64) -> PyResult<Option<Bound<'py, PyAny>>> {
        fn take<'py, T>(
            rows: &mut Rows<T>,
            py: Python<'py>,
            end: u64,
        ) -> PyResult<Option<Bound<'py, PyAny>>>
        where
            Option<T>: IntoPyObject<'py>,
        {
            let Some(row) = rows.next() else {
                return Ok(None);
            };
            let hit = row.map_err(|e| item_error(end - rows.len() as u64 - 1, e))?;
            hit.into_bound_py_any(py).map(Some)
        }
        match self {
            Self::Scores(rows) => take(rows, py, end),
            Self::Paths(rows) => take(rows, py, end),
        }
    }
}

struct Source {
    input: Option<Py<PyIterator>>,
    pending: Option<Py<PyBaseException>>,
    index: u64,
    batch_size: usize,
    batch_bytes: usize,
}

impl Source {
    fn batch<'py, T>(
        &mut self,
        py: Python<'py>,
        parse: impl Fn(Bound<'py, PyAny>, u64) -> PyResult<(T, usize)>,
    ) -> PyResult<Vec<T>> {
        if let Some(error) = self.pending.take() {
            return Err(PyErr::from_value(error.into_bound(py).into_any()));
        }
        let Some(input) = self.input.take() else {
            return Ok(Vec::new());
        };
        py.check_signals()?;
        let mut input = input.into_bound(py);
        let mut items = Vec::new();
        let mut bytes = 0usize;
        while items.len() < self.batch_size && bytes < self.batch_bytes {
            let Some(item) = input.next() else {
                return Ok(items);
            };
            match item.and_then(|item| {
                if self.index == u64::MAX {
                    return Err(PyOverflowError::new_err("too many stream records"));
                }
                parse(item, self.index)
            }) {
                Ok((record, len)) => {
                    self.index += 1;
                    bytes = bytes.saturating_add(len);
                    items.push(record);
                }
                Err(error) if items.is_empty() => return Err(error),
                Err(error) => {
                    // Preserve the exception and traceback until all preceding
                    // rows (including any earlier native failure) are consumed.
                    self.pending = Some(error.into_value(py));
                    return Ok(items);
                }
            }
        }
        self.input = Some(input.unbind());
        Ok(items)
    }
}

struct Stream {
    source: Source,
    reference: Option<Sequence>,
    options: Options,
    results: Results,
}

impl Stream {
    fn next<'py>(&mut self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        if let Some(row) = self.results.next(py, self.source.index)? {
            return Ok(Some(row));
        }
        if let Some(reference) = &self.reference {
            let queries = self.source.batch(py, |item, i| {
                let q = Sequence::item(item, i, " query")?;
                let len = q.bytes().len();
                Ok((q, len))
            })?;
            if queries.is_empty() {
                return Ok(None);
            }
            let target = reference.bytes();
            py.detach(|| {
                self.results
                    .fill(&self.options, &queries, |q| (q.bytes(), target))
            });
        } else {
            let pairs = self.source.batch(py, |item, i| {
                let (q, t) = unpack(item, i, "(query, target)")?;
                let q = Sequence::item(q, i, " query")?;
                let t = Sequence::item(t, i, " target")?;
                let len = q.bytes().len() + t.bytes().len();
                Ok(((q, t), len))
            })?;
            if pairs.is_empty() {
                return Ok(None);
            }
            py.detach(|| {
                self.results
                    .fill(&self.options, &pairs, |(q, t)| (q.bytes(), t.bytes()))
            });
        }
        self.results.next(py, self.source.index)
    }
}

#[pyclass(module = "rust_edlib._native", name = "_PairIter")]
pub(super) struct PairIter(Option<Stream>);

impl PairIter {
    fn new(
        pairs: &Bound<'_, PyAny>,
        options: Options,
        results: Results,
        reference: Option<Bound<'_, PyAny>>,
        batch_size: isize,
        batch_bytes: isize,
    ) -> PyResult<Self> {
        if batch_size <= 0 || batch_bytes <= 0 {
            return Err(PyValueError::new_err(
                "batch_size and batch_bytes must be positive",
            ));
        }
        Ok(Self(Some(Stream {
            options,
            results,
            reference: reference.map(Sequence::shared).transpose()?,
            source: Source {
                input: Some(iterable(pairs)?.unbind()),
                pending: None,
                index: 0,
                batch_size: batch_size as usize,
                batch_bytes: batch_bytes as usize,
            },
        })))
    }
}

#[pymethods]
impl PairIter {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__<'py>(&mut self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(stream) = &mut self.0 else {
            return Ok(None);
        };
        let row = stream.next(py);
        if !matches!(row, Ok(Some(_))) {
            self.0 = None;
        }
        row
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Some(stream) = &self.0 {
            visit.call(&stream.source.input)?;
            visit.call(&stream.source.pending)?;
        }
        Ok(())
    }

    fn __clear__(&mut self) {
        self.0 = None;
    }
}

/// Yield scores in order for pairs, or for queries against one shared target.
/// Stop each batch at batch_size records or after reaching batch_bytes of input.
#[pyfunction(signature = (pairs, *, mode="global", max_distance=None, additional_equalities=None, hint=None, reference=None, batch_size=1024, batch_bytes=1048576))]
#[allow(clippy::too_many_arguments)]
pub(super) fn distance_iter(
    pairs: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
    hint: Option<usize>,
    reference: Option<Bound<'_, PyAny>>,
    batch_size: isize,
    batch_bytes: isize,
) -> PyResult<PairIter> {
    let options = Options::new(mode, max_distance, additional_equalities, hint)?;
    PairIter::new(
        pairs,
        options,
        Results::Scores(Default::default()),
        reference,
        batch_size,
        batch_bytes,
    )
}

/// Yield owned paths in input order, with None for misses. With reference=,
/// supply queries instead of pairs. The reference does not count toward batch_bytes.
#[pyfunction(signature = (pairs, *, mode="global", max_distance=None, additional_equalities=None, reference=None, batch_size=1024, batch_bytes=1048576))]
pub(super) fn align_iter(
    pairs: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
    reference: Option<Bound<'_, PyAny>>,
    batch_size: isize,
    batch_bytes: isize,
) -> PyResult<PairIter> {
    let options = Options::new(mode, max_distance, additional_equalities, None)?;
    PairIter::new(
        pairs,
        options,
        Results::Paths(Default::default()),
        reference,
        batch_size,
        batch_bytes,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pyo3::types::PyList;

    #[test]
    fn overflow_follows_buffered_scores_and_misses() -> PyResult<()> {
        Python::initialize();
        Python::attach(|py| {
            let pairs = PyList::new(py, [("A", "A"), ("A", "T"), ("C", "C")])?;
            let mut iter =
                distance_iter(pairs.as_any(), "global", Some(0), None, None, None, 3, 1024)?;
            iter.0.as_mut().unwrap().source.index = u64::MAX - 2;
            assert_eq!(iter.__next__(py)?.unwrap().extract::<usize>()?, 0);
            assert!(iter.__next__(py)?.unwrap().is_none());
            assert!(
                iter.__next__(py)
                    .unwrap_err()
                    .is_instance_of::<PyOverflowError>(py)
            );
            assert!(iter.__next__(py)?.is_none());
            Ok(())
        })
    }
}
