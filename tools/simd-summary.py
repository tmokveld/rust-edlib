"""Summarize the rotated width/simd matrix from tools/controls.sh."""

import csv
import statistics
import sys
from collections import defaultdict


def summarize(rows, output):
    # Rotation changes the order of sources, never the replicate number.
    # Seed and operation are part of the case name; never pool them.
    samples = defaultdict(dict)
    for row in rows:
        key = row["case"], int(row["source"])
        replicate = int(row["replicate"])
        if replicate in samples[key]:
            raise ValueError(f"duplicate replicate {replicate} for {key}")
        samples[key][replicate] = float(row["ns_per_call"])

    if not samples:
        raise ValueError("no measurements")
    rounds = set(next(iter(samples.values())))
    if len(rounds) < 2 or rounds != set(range(1, len(rounds) + 1)):
        raise ValueError("expected a first process and at least one warm repeat")
    medians = {}
    for key, times in samples.items():
        if times.keys() != rounds:
            raise ValueError(f"incomplete replicates for {key}")
        medians[key] = statistics.median(t for r, t in times.items() if r != 1)

    output.writerow(("case", "source", "first_ns", "warm_min_ns", "warm_median_ns",
                     "warm_max_ns", "alignments_per_s", "vs_original", "vs_portable"))
    for (case, source), median in sorted(medians.items()):
        times = samples[case, source]
        first = times.pop(1)
        # batch-MxB-nN-sS reports one scan of B independent queries.
        count = int(case.split("-")[1].split("x")[1]) if case.startswith("batch-") else 1
        rate = "-" if case.endswith("/break") else f"{count * 1e9 / median:.0f}"
        output.writerow((case, source, first, min(times.values()), f"{median:.2f}",
                         max(times.values()), rate,
                         f"{medians[case, 1] / median:.3f}", f"{medians[case, 2] / median:.3f}"))


if __name__ == "__main__":
    with open(sys.argv[1], newline="") as source:
        summarize(csv.DictReader(source, delimiter="\t"),
                  csv.writer(sys.stdout, delimiter="\t", lineterminator="\n"))
