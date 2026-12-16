use crate::input::{Sequence, equalities, sequence, sequences};
use crate::result::{Alignment, Location, OptimalAlignments};
use crate::{batch, overflow};
use pyo3::exceptions::{PyOverflowError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyList;
use rust_edlib::{
    self as ed, AlignConfig, AlignError, AlignmentMode as Mode, AlignmentTask as Task, EqualityPair,
};

pub(super) struct Options {
    mode: Mode,
    cutoff: Option<usize>,
    pairs: Vec<EqualityPair>,
    hint: Option<usize>,
}

impl Options {
    pub(super) fn new(
        mode: &str,
        cutoff: Option<usize>,
        additional: Option<&Bound<'_, PyAny>>,
        hint: Option<usize>,
    ) -> PyResult<Self> {
        let mode = match mode {
            "global" => Mode::Global,
            "prefix" => Mode::Prefix,
            "suffix" => Mode::Suffix,
            "infix" => Mode::Infix,
            _ => {
                return Err(PyValueError::new_err(
                    "mode must be 'global', 'prefix', 'suffix' or 'infix'",
                ));
            }
        };
        let pairs = equalities(additional)?;
        if hint.is_some() && (mode != Mode::Global || cutoff.is_some() || !pairs.is_empty()) {
            return Err(PyValueError::new_err(
                "hint requires global distance without max_distance or additional_equalities",
            ));
        }
        Ok(Self {
            mode,
            cutoff,
            pairs,
            hint,
        })
    }

    pub(super) fn score(&self, q: &[u8], t: &[u8]) -> Result<Option<usize>, AlignError> {
        match self.hint {
            Some(hint) => ed::distance_with_hint(q, t, hint).map(Some),
            None => ed::score(q, t, self.mode, self.cutoff, &self.pairs),
        }
    }

    pub(super) fn trace(&self, q: &[u8], t: &[u8]) -> Result<Option<Alignment>, AlignError> {
        Ok(ed::align_runs(q, t, self.mode, self.cutoff, &self.pairs)?
            .map(|hit| Alignment::new(hit, q.len(), t.len())))
    }
}

fn pair<T: Send>(
    query: &Bound<'_, PyAny>,
    target: &Bound<'_, PyAny>,
    compute: impl FnOnce(&[u8], &[u8]) -> Result<T, AlignError> + Send,
) -> PyResult<T> {
    let (q, t) = (sequence(query)?, sequence(target)?);
    query.py().detach(|| compute(q, t)).map_err(overflow)
}

/// Minimum edit count or None above the inclusive cutoff. A global hint is an estimate, not a limit.
#[pyfunction(signature = (query, target, *, mode="global", max_distance=None, additional_equalities=None, hint=None))]
pub(super) fn distance(
    query: &Bound<'_, PyAny>,
    target: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
    hint: Option<usize>,
) -> PyResult<Option<usize>> {
    let options = Options::new(mode, max_distance, additional_equalities, hint)?;
    pair(query, target, |q, t| options.score(q, t))
}

/// Find one optimal half-open placement of the whole query without traceback.
#[pyfunction(signature = (query, target, *, mode="global", max_distance=None, additional_equalities=None))]
pub(super) fn locate(
    query: &Bound<'_, PyAny>,
    target: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
) -> PyResult<Option<Location>> {
    let options = Options::new(mode, max_distance, additional_equalities, None)?;
    pair(query, target, |q, t| {
        let hit = ed::locate(q, t, options.mode, options.cutoff, &options.pairs)?;
        Ok(hit.map(|h| Location::new(q.len(), h)))
    })
}

/// Return one minimum-edit path in global, prefix, suffix or infix mode.
#[pyfunction(signature = (query, target, *, mode="global", max_distance=None, additional_equalities=None))]
pub(super) fn align(
    query: &Bound<'_, PyAny>,
    target: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
) -> PyResult<Option<Alignment>> {
    let options = Options::new(mode, max_distance, additional_equalities, None)?;
    pair(query, target, |q, t| options.trace(q, t))
}

/// Collect all reported optimal ends ('distance'), also starts ('locations'),
/// or both plus Edlib's traceback for the first reported span ('path').
#[pyfunction(signature = (query, target, *, mode="global", max_distance=None, additional_equalities=None, task="locations"))]
pub(super) fn align_all(
    query: &Bound<'_, PyAny>,
    target: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
    task: &str,
) -> PyResult<Option<OptimalAlignments>> {
    let task = match task {
        "distance" => Task::Distance,
        "locations" => Task::Locations,
        "path" => Task::Path,
        _ => {
            return Err(PyValueError::new_err(
                "task must be 'distance', 'locations' or 'path'",
            ));
        }
    };
    let options = Options::new(mode, max_distance, additional_equalities, None)?;
    let config = AlignConfig {
        mode: options.mode,
        task,
        max_distance: options.cutoff,
        additional_equalities: &options.pairs,
    };
    pair(query, target, |q, t| {
        let report = ed::align(q, t, &config)?;
        Ok(OptimalAlignments::new(report, q.len(), t.len()))
    })
}

pub(super) fn item_error(index: u64, error: AlignError) -> PyErr {
    PyOverflowError::new_err(format!("item {index}: {error}"))
}

pub(super) fn scores(
    targets: &[Sequence],
    compute: impl Fn(&[u8]) -> Result<Option<usize>, AlignError> + Sync,
) -> PyResult<Vec<Option<usize>>> {
    // Parallel short-circuiting could report a later failure first.
    let rows = batch::map(targets, |t| compute(t.bytes()));
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| row.map_err(|e| item_error(i as u64, e)))
        .collect()
}

/// Score one query against independent targets in parallel. Keep order and None slots.
#[pyfunction(signature = (query, targets, *, mode="global", max_distance=None, additional_equalities=None, hint=None))]
pub(super) fn distance_many(
    query: &Bound<'_, PyAny>,
    targets: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
    hint: Option<usize>,
) -> PyResult<Vec<Option<usize>>> {
    let options = Options::new(mode, max_distance, additional_equalities, hint)?;
    let q = sequence(query)?;
    let targets = sequences(targets)?;
    query.py().detach(|| {
        let k = max_distance.unwrap_or(q.len());
        if options.mode == Mode::Infix
            && let Some(prepared) = ed::InfixQuery::for_batch(
                q,
                targets.iter().map(|t| t.bytes().len()),
                k,
                &options.pairs,
            )
            .map_err(overflow)?
        {
            return scores(&targets, |t| prepared.distance_at_most(t, k));
        }
        scores(&targets, |t| options.score(q, t))
    })
}

/// Align one query against independent targets in parallel. Keep order and None slots.
#[pyfunction(signature = (query, targets, *, mode="global", max_distance=None, additional_equalities=None))]
pub(super) fn align_many<'py>(
    query: &Bound<'py, PyAny>,
    targets: &Bound<'_, PyAny>,
    mode: &str,
    max_distance: Option<usize>,
    additional_equalities: Option<&Bound<'_, PyAny>>,
) -> PyResult<Bound<'py, PyList>> {
    let options = Options::new(mode, max_distance, additional_equalities, None)?;
    let q = sequence(query)?;
    let targets = sequences(targets)?;
    let py = query.py();
    let list = PyList::empty(py);
    // Move paths straight into Python and recycle at most 1 MiB of result slots.
    const BLOCK: usize = (1 << 20) / size_of::<Result<Option<Alignment>, AlignError>>();
    let mut rows = Vec::new();
    for chunk in targets.chunks(BLOCK) {
        py.detach(|| batch::map_into(chunk, &mut rows, |t| options.trace(q, t.bytes())));
        for row in rows.drain(..) {
            list.append(row.map_err(|e| item_error(list.len() as u64, e))?)?;
        }
    }
    Ok(list)
}
