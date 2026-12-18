"""Unit-cost alignment and approximate substring search on bytes or ASCII strings."""

from ._native import (
    Alignment,
    AlignmentStats,
    IncrementalGlobal,
    IncrementalGlobalState,
    InfixQuery,
    Location,
    OptimalAlignments,
    ShortInfixBatch,
    ShortOverhang,
    __version__,
    align,
    align_all,
    align_iter,
    align_many,
    distance,
    distance_iter,
    distance_many,
    locate,
)

__all__ = [
    "Alignment", "AlignmentStats", "IncrementalGlobal", "IncrementalGlobalState",
    "InfixQuery", "Location", "OptimalAlignments", "ShortInfixBatch", "ShortOverhang",
    "__version__", "align", "align_all", "align_iter", "align_many", "distance",
    "distance_iter", "distance_many", "locate",
]
