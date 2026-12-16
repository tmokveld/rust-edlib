use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::PyTuple;
use rust_edlib::{CigarFormat, Run, RunAlignment};

type Span = (usize, usize);

/// One optimal placement without traceback. Both byte ranges exclude the end.
#[pyclass(module = "rust_edlib", frozen, get_all)]
pub(super) struct Location {
    score: usize,
    query: Span,
    target: Span,
}

impl Location {
    pub(super) fn new(query_len: usize, hit: rust_edlib::Location) -> Self {
        Self {
            score: hit.score,
            query: (0, query_len),
            target: (hit.target.start, hit.target.end),
        }
    }
}

#[pymethods]
impl Location {
    fn __repr__(&self) -> String {
        format!(
            "Location(score={}, query={:?}, target={:?})",
            self.score, self.query, self.target
        )
    }
}

/// Counts on one path. Identity includes gaps; coverage uses full input lengths.
#[pyclass(module = "rust_edlib", frozen, get_all)]
pub(super) struct AlignmentStats {
    matches: usize,
    mismatches: usize,
    insertions: usize,
    deletions: usize,
    edits: usize,
    aligned_columns: usize,
    gap_opens: usize,
    insertion_runs: usize,
    deletion_runs: usize,
    identity: Option<f64>,
    query_coverage: Option<f64>,
    target_coverage: Option<f64>,
}

impl AlignmentStats {
    fn new(stats: rust_edlib::AlignmentStats, target_len: usize) -> Self {
        Self {
            matches: stats.matches,
            mismatches: stats.mismatches,
            insertions: stats.insertions,
            deletions: stats.deletions,
            edits: stats.edits(),
            aligned_columns: stats.aligned_columns(),
            gap_opens: stats.gap_opens(),
            insertion_runs: stats.insertion_runs,
            deletion_runs: stats.deletion_runs,
            identity: stats.identity(),
            query_coverage: stats.query_coverage(),
            target_coverage: stats.target_coverage(target_len),
        }
    }
}

#[pymethods]
impl AlignmentStats {
    fn __repr__(&self) -> String {
        format!(
            "AlignmentStats(matches={}, mismatches={}, insertions={}, deletions={}, gap_opens={})",
            self.matches, self.mismatches, self.insertions, self.deletions, self.gap_opens
        )
    }
}

/// One owned optimal path. I consumes query bytes and D consumes target bytes.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct Alignment {
    hit: RunAlignment,
    query_len: usize,
    target_len: usize,
    stats: PyOnceLock<Py<AlignmentStats>>,
}

impl Alignment {
    pub(super) fn new(hit: RunAlignment, query_len: usize, target_len: usize) -> Self {
        Self {
            hit,
            query_len,
            target_len,
            stats: PyOnceLock::new(),
        }
    }
}

#[pymethods]
impl Alignment {
    #[getter]
    fn score(&self) -> usize {
        self.hit.score
    }

    #[getter]
    fn edits(&self) -> usize {
        self.hit.score
    }

    #[getter]
    fn query(&self) -> Span {
        (0, self.query_len)
    }

    #[getter]
    fn target(&self) -> Span {
        (self.hit.target.start, self.hit.target.end)
    }

    /// Extended CIGAR: = match, X mismatch, I query-only, D target-only.
    #[getter]
    fn cigar(&self, py: Python<'_>) -> String {
        py.detach(|| self.hit.cigar(CigarFormat::Extended).to_string())
    }

    /// Standard CIGAR combines adjacent matches and mismatches into M runs.
    #[getter]
    fn standard_cigar(&self, py: Python<'_>) -> String {
        py.detach(|| self.hit.cigar(CigarFormat::Standard).to_string())
    }

    /// Cached counts, identity and coverage; undefined ratios are None.
    #[getter]
    fn stats(&self, py: Python<'_>) -> PyResult<Py<AlignmentStats>> {
        let stats = self.stats.get_or_try_init(py, || {
            let counts = py.detach(|| self.hit.stats());
            Py::new(py, AlignmentStats::new(counts, self.target_len))
        })?;
        Ok(stats.clone_ref(py))
    }

    fn __repr__(&self) -> String {
        format!(
            "Alignment(score={}, query={:?}, target={:?}, runs={})",
            self.score(),
            self.query(),
            self.target(),
            self.hit.runs.len()
        )
    }
}

/// Edlib's reported optimal ends, optional ranges and optional first-span path.
#[pyclass(module = "rust_edlib", frozen)]
pub(super) struct OptimalAlignments {
    result: rust_edlib::Alignment,
    #[pyo3(get)]
    score: usize,
    #[pyo3(get)]
    query: Span,
    target_len: usize,
    ends: PyOnceLock<Py<PyTuple>>,
    locations: PyOnceLock<Py<PyTuple>>,
    path: PyOnceLock<Py<Alignment>>,
}

impl OptimalAlignments {
    pub(super) fn new(
        result: rust_edlib::Alignment,
        query_len: usize,
        target_len: usize,
    ) -> Option<Self> {
        Some(Self {
            score: result.edit_distance()?,
            result,
            query: (0, query_len),
            target_len,
            ends: PyOnceLock::new(),
            locations: PyOnceLock::new(),
            path: PyOnceLock::new(),
        })
    }
}

#[pymethods]
impl OptimalAlignments {
    /// Exclusive target offsets in reporting order, including zero when reported.
    #[getter]
    fn ends(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        let ends = self.ends.get_or_try_init(py, || {
            PyTuple::new(py, self.result.end_offsets()).map(Bound::unbind)
        })?;
        Ok(ends.clone_ref(py))
    }

    /// Half-open target ranges, or None for task='distance'.
    #[getter]
    fn locations(&self, py: Python<'_>) -> PyResult<Option<Py<PyTuple>>> {
        let Some(spans) = self.result.locations() else {
            return Ok(None);
        };
        let locations = self.locations.get_or_try_init(py, || {
            PyTuple::new(py, spans.map(|s| (s.start, s.end))).map(Bound::unbind)
        })?;
        Ok(Some(locations.clone_ref(py)))
    }

    /// Traceback for the first reported location, or None unless task='path'.
    #[getter]
    fn path(&self, py: Python<'_>) -> PyResult<Option<Py<Alignment>>> {
        let Some(units) = self.result.path() else {
            return Ok(None);
        };
        let path = self.path.get_or_try_init(py, || {
            // Keep the original unit traceback's tie choice. A second call to
            // align_runs on the selected span could choose a different path.
            let runs = py.detach(|| {
                units
                    .chunk_by(|a, b| a == b)
                    .map(|chunk| Run {
                        op: chunk[0],
                        len: chunk.len(),
                    })
                    .collect()
            });
            let target = self.result.locations().unwrap().next().unwrap();
            let hit = RunAlignment {
                score: self.score,
                target,
                runs,
            };
            Py::new(py, Alignment::new(hit, self.query.1, self.target_len))
        })?;
        Ok(Some(path.clone_ref(py)))
    }

    fn __repr__(&self) -> String {
        format!(
            "OptimalAlignments(score={}, query={:?}, ends={}, traceback={})",
            self.score,
            self.query,
            self.result.end_offsets().len(),
            self.result.path().is_some()
        )
    }
}
