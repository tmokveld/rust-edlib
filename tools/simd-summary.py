"""Summarize rotated width, simd and search matrices from tools/controls.sh."""

import csv
import statistics
import sys
from collections import defaultdict


def summarize(rows, output):
    # Rotation changes the order of sources, never the replicate number.
    # The search panel uses the same case name for multiple workload shapes.
    samples = defaultdict(dict)
    for row in rows:
        case = (row["case"], row.get("seed", "-"), int(row["m"]), int(row["n"]),
                int(row["queries"]), row["k"])
        key = case, int(row["source"])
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
                     "warm_max_ns", "alignments_per_s", "vs_original", "vs_portable",
                     "seed", "m", "n", "queries", "k"))
    for (case, source), median in sorted(medians.items()):
        times = samples[case, source]
        first = times.pop(1)
        name, seed, m, n, queries, k = case
        rate = "-" if name.endswith(("/break", "/setup")) else f"{queries * 1e9 / median:.0f}"
        output.writerow((name, source, first, min(times.values()), f"{median:.2f}",
                         max(times.values()), rate,
                         f"{medians[case, 1] / median:.3f}", f"{medians[case, 2] / median:.3f}",
                         seed, m, n, queries, k))


if __name__ == "__main__":
    with open(sys.argv[1], newline="") as source:
        summarize(csv.DictReader(source, delimiter="\t"),
                  csv.writer(sys.stdout, delimiter="\t", lineterminator="\n"))
