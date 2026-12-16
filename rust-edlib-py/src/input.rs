use pyo3::exceptions::{PyOverflowError, PyStopIteration, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::pybacked::{PyBackedBytes, PyBackedStr};
use pyo3::types::{PyBytes, PyInt, PyIterator, PyString, PyTuple, PyType};
use rust_edlib::EqualityPair;

fn non_ascii() -> PyErr {
    PyValueError::new_err("expected ASCII str; use bytes for non-ASCII input")
}

// UTF-8 has one byte per code point exactly for ASCII. CPython stores both
// lengths, so even a short anchored search need not scan a long free flank.
fn ascii(text: &str, code_points: usize) -> PyResult<&[u8]> {
    if text.len() != code_points {
        return Err(non_ascii());
    }
    Ok(text.as_bytes())
}

pub(super) fn sequence<'a>(obj: &'a Bound<'_, PyAny>) -> PyResult<&'a [u8]> {
    if let Ok(bytes) = obj.cast::<PyBytes>() {
        return Ok(bytes.as_bytes());
    }
    let text = obj
        .cast::<PyString>()
        .map_err(|_| PyTypeError::new_err("expected bytes or an ASCII str"))?;
    ascii(
        text.to_str().map_err(|_| non_ascii())?,
        text.code_point_len()?,
    )
}

// A generator may release its last reference as soon as we pull the next item.
// PyBacked* keeps the immutable storage alive and accessible without the GIL.
pub(super) enum Sequence {
    Bytes(PyBackedBytes),
    Text(PyBackedStr),
}

impl Sequence {
    fn new(obj: Bound<'_, PyAny>) -> PyResult<Self> {
        let obj = match obj.cast_into::<PyBytes>() {
            Ok(bytes) => return Ok(Self::Bytes(bytes.into())),
            Err(e) => e.into_inner(),
        };
        let text = obj
            .cast_into::<PyString>()
            .map_err(|_| PyTypeError::new_err("expected bytes or an ASCII str"))?;
        let code_points = text.code_point_len()?;
        let text = PyBackedStr::try_from(text).map_err(|_| non_ascii())?;
        ascii(&text, code_points)?;
        Ok(Self::Text(text))
    }

    // Only retain exact builtins across calls: unlike subclasses, they cannot
    // have attributes pointing back to the stream or prepared query.
    pub(super) fn shared(obj: Bound<'_, PyAny>) -> PyResult<Self> {
        if obj.is_exact_instance_of::<PyBytes>() || obj.is_exact_instance_of::<PyString>() {
            Self::new(obj)
        } else {
            Ok(Self::Bytes(PyBytes::new(obj.py(), sequence(&obj)?).into()))
        }
    }

    pub(super) fn item(obj: Bound<'_, PyAny>, index: u64, name: &str) -> PyResult<Self> {
        let py = obj.py();
        Self::new(obj).map_err(|e| indexed(py, e, index, name))
    }

    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Text(text) => text.as_bytes(),
        }
    }
}

fn is_sequence(obj: &Bound<'_, PyAny>) -> bool {
    obj.is_instance_of::<PyBytes>() || obj.is_instance_of::<PyString>()
}

pub(super) fn iterable<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyIterator>> {
    if is_sequence(obj) {
        return Err(PyTypeError::new_err(
            "expected an iterable of records, not a single sequence",
        ));
    }
    obj.try_iter()
}

pub(super) fn sequences(obj: &Bound<'_, PyAny>) -> PyResult<Vec<Sequence>> {
    iterable(obj)?
        .enumerate()
        .map(|(i, item)| Sequence::item(item?, i as u64, ""))
        .collect()
}

fn indexed(py: Python<'_>, err: PyErr, index: u64, name: &str) -> PyErr {
    let message = format!("item {index}{name}: {}", err.value(py));
    if err.is_instance_of::<PyTypeError>(py) {
        PyTypeError::new_err(message)
    } else if err.is_instance_of::<PyValueError>(py) {
        PyValueError::new_err(message)
    } else if err.is_instance_of::<PyOverflowError>(py) {
        PyOverflowError::new_err(message)
    } else {
        err
    }
}

// As in Bitfront, inspect the actual type namespaces only on failure. User
// __iter__ implementations can raise even a traceback-free TypeError; preserve
// it unless iteration is absent or explicitly disabled. Avoid metaclass hooks.
fn missing_iter(item: &Bound<'_, PyAny>) -> PyResult<bool> {
    let slots = item.py().get_type::<PyType>().getattr("__dict__")?;
    let mro = slots
        .get_item("__mro__")?
        .call_method1("__get__", (item.get_type(),))?;
    let namespace = slots.get_item("__dict__")?;
    for base in mro.cast::<PyTuple>()?.iter() {
        let attrs = namespace.call_method1("__get__", (base,))?;
        if attrs.contains("__iter__")? {
            return Ok(attrs.get_item("__iter__")?.is_none());
        }
    }
    Ok(true)
}

pub(super) fn unpack<'py>(
    item: Bound<'py, PyAny>,
    index: u64,
    kind: &str,
) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyAny>)> {
    let bad_pair = || PyTypeError::new_err(format!("item {index}: expected a {kind} pair"));
    if let Ok(pair) = item.cast_exact::<PyTuple>() {
        if pair.len() != 2 {
            return Err(bad_pair());
        }
        return Ok((pair.get_item(0)?, pair.get_item(1)?));
    }
    if is_sequence(&item) {
        return Err(bad_pair());
    }
    let py = item.py();
    let annotate = |err: &PyErr| {
        // A user exception may override add_note. Never mask the original
        // exception or lose its traceback if annotation itself fails.
        let _ = err.add_note(py, format!("item {index}: while reading a {kind} pair"));
    };
    let mut parts = item.try_iter().map_err(|err| {
        if err.is_instance_of::<PyStopIteration>(py)
            || (err.value(py).is_exact_instance_of::<PyTypeError>()
                && err.traceback(py).is_none()
                && matches!(missing_iter(&item), Ok(true)))
        {
            let error = bad_pair();
            error.set_cause(py, Some(err));
            error
        } else {
            annotate(&err);
            err
        }
    })?;
    // Never exhaust an arbitrary iterable just to check its arity.
    let mut next = || parts.next().transpose().inspect_err(annotate);
    let a = next()?.ok_or_else(bad_pair)?;
    let b = next()?.ok_or_else(bad_pair)?;
    if next()?.is_some() {
        return Err(bad_pair());
    }
    Ok((a, b))
}

fn symbol(value: &Bound<'_, PyAny>) -> PyResult<u8> {
    if value.is_instance_of::<PyInt>() {
        return value
            .extract()
            .map_err(|_| PyValueError::new_err("equality byte must be between 0 and 255"));
    }
    match sequence(value)? {
        [byte] => Ok(*byte),
        _ => Err(PyValueError::new_err(
            "each equality symbol must be exactly one byte",
        )),
    }
}

pub(super) fn equalities(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Vec<EqualityPair>> {
    let Some(obj) = obj else {
        return Ok(Vec::new());
    };
    iterable(obj)?
        .enumerate()
        .map(|(index, item)| {
            let index = index as u64;
            let (a, b) = unpack(item?, index, "byte equality")?;
            let byte =
                |v| symbol(v).map_err(|e| indexed(obj.py(), e, index, " in additional_equalities"));
            Ok(EqualityPair::new(byte(&a)?, byte(&b)?))
        })
        .collect()
}
