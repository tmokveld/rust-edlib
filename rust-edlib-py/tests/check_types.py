"""Check the installed stubs with mypy --strict (including unused ignores)."""
from collections.abc import Iterator
from typing import assert_type

import rust_edlib as ed


def check_result_construction() -> None:
    # These types are returned by the extension, not constructed by callers.
    ed.Location()  # type: ignore[call-arg]
    ed.Alignment()  # type: ignore[call-arg]
    ed.AlignmentStats()  # type: ignore[call-arg]
    ed.OptimalAlignments()  # type: ignore[call-arg]
    ed.IncrementalGlobalState()  # type: ignore[call-arg]


def check_incremental() -> None:
    queries: list[str | bytes] = ["AC", b"AG"]
    prepared = ed.IncrementalGlobal(iter(queries))
    state = assert_type(prepared.start(), ed.IncrementalGlobalState)
    state.extend("A")
    branch = assert_type(state.clone(), ed.IncrementalGlobalState)
    for byte in b"\0\xff":
        branch.push(byte)
    state.push(b"C")
    branch.clone_from(state)
    branch.push("G")
    branch.extend(b"TT")
    assert_type(branch.distances(), list[int])
    state.push(1.5)  # type: ignore[arg-type]
    state.extend(1)  # type: ignore[arg-type]
    state.clone_from(prepared)  # type: ignore[arg-type]


def check_distance_hints(estimate: int | None) -> None:
    pairs = [(b"AC", "AG")]
    assert_type(ed.distance("AC", "AG", hint=estimate), int)
    assert_type(ed.distance("AC", "AG", hint=1, additional_equalities=()), int)
    assert_type(ed.distance_many("AC", ["AG"], mode="global", hint=0), list[int])
    assert_type(ed.distance_iter(pairs, hint=0), Iterator[int])
    assert_type(ed.distance_iter(["AC"], reference=b"AG", hint=0), Iterator[int])
    assert_type(ed.distance("AC", "AG", mode="prefix", max_distance=1), int | None)
    assert_type(ed.distance_many("AC", ["AG"], additional_equalities=[("C", "G")]), list[int])
    assert_type(ed.distance_iter(pairs, mode="suffix", max_distance=0), Iterator[int | None])

    # Each call must be rejected. An overly broad overload makes its ignore
    # unused, which fails the strict check.
    ed.distance("A", "A", mode="infix", hint=0)  # type: ignore[call-overload]
    ed.distance("A", "A", max_distance=1, hint=1)  # type: ignore[call-overload]
    ed.distance_many("A", ["A"], mode="prefix", hint=0)  # type: ignore[call-overload]
    ed.distance_many("A", ["A"], max_distance=0, hint=0)  # type: ignore[call-overload]
    ed.distance_iter(pairs, mode="suffix", hint=1)  # type: ignore[call-overload]
    ed.distance_iter(["A"], reference="A", max_distance=0, hint=0)  # type: ignore[call-overload]
    equalities = [("A", "G")]
    ed.distance("A", "G", additional_equalities=equalities, hint=0)  # type: ignore[arg-type]
    ed.distance_many("A", ["G"], additional_equalities=equalities, hint=0)  # type: ignore[arg-type]
    ed.distance_iter(pairs, additional_equalities=equalities, hint=0)  # type: ignore[arg-type]
    ed.distance_iter(["A"], reference="G", additional_equalities=equalities, hint=0)  # type: ignore[arg-type]
