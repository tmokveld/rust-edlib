"""Matched incremental binding workload. Run via run.sh from this directory."""

from pathlib import Path
from random import Random
from statistics import median
import sys
from time import perf_counter_ns

import rust_edlib as ed


LENGTHS = range(1152, 2945, 256)
FIXTURE = Path("fixture.bin")


def generate():
    rng = Random(8431)
    reference = bytes(rng.choices(b"ACGT", k=max(LENGTHS)))

    def mutate(seq, k):
        return bytes(b if rng.randrange(k) else rng.choice(b"ACGT") for b in seq)

    target = reference[:2048]
    other = mutate(target, 20)
    queries = b"".join(mutate(reference[:m], 50) for m in LENGTHS)
    FIXTURE.write_bytes(target + other + queries)


def reference_scores(queries, target, chunks, totals):
    # Same order as the three incremental clients, but score whole prefixes.
    def emit(prefix):
        scores = [ed.distance(query, prefix) for query in queries]
        print(*scores, sep="\n")
        return sum(scores)

    for mode in ("push", "extend"):
        print(len(queries), mode, emit(target), sep="\t", file=totals)
    prefix = b""
    total = 0
    for regular, variant in chunks:
        total += emit(prefix + variant)
        prefix += regular
        total += emit(prefix)
    print(len(queries), "branch", total, sep="\t", file=totals)


def measure(queries, target, chunks, check):
    prepared = ed.IncrementalGlobal(queries)
    empty = prepared.start()
    state = empty.clone()

    def scores(s):
        values = s.distances()
        if check:
            print(*values, sep="\n")
        return sum(values)

    def push():
        state.clone_from(empty)
        for byte in target:
            state.push(byte)
        return scores(state)

    def extend():
        state.clone_from(empty)
        state.extend(target)
        return scores(state)

    def branch():
        trunk = prepared.start()
        fork = trunk.clone()
        total = 0
        for regular, variant in chunks:
            fork.clone_from(trunk)
            fork.extend(variant)
            trunk.extend(regular)
            total += scores(fork) + scores(trunk)
        return total

    for task in (push, extend, branch):
        expected = task()
        if check:
            continue
        n = 200 if len(queries) == 1 else 50
        start = perf_counter_ns()
        actual = sum(task() for _ in range(n))
        ns = (perf_counter_ns() - start) / n
        assert actual == n * expected
        print(len(queries), task.__name__, expected, f"{ns:.1f}", sep="\t")


def summary(rounds):
    print("queries\tmode\tbinding\tfirst\twarm_median\twarm_min\twarm_max\tunit")
    for binding in ("rust", "c", "python"):
        data = {}
        for i in range(rounds):
            for row in Path(f"{binding}.{i}.tsv").read_text().splitlines():
                count, mode, _, ns = row.split()
                value = float(ns) / (1000 if mode == "branch" else 2048)
                data.setdefault((count, mode), []).append(value)
        for (count, mode), (first, *warm) in data.items():
            unit = "us/workload" if mode == "branch" else "ns/byte"
            times = (first, median(warm), min(warm), max(warm))
            print(count, mode, binding, *(f"{t:.2f}" for t in times), unit, sep="\t")


def main(action):
    if action == "summary":
        summary(int(sys.argv[2]))
        return
    if action == "generate":
        generate()
    with FIXTURE.open("rb") as f:
        target, other = f.read(2048), f.read(2048)
        long = [f.read(m) for m in LENGTHS]
    chunks = [(target[i:i + 256], other[i:i + 256]) for i in range(0, 2048, 256)]
    cases = ([target[:16]], long)
    if action == "generate":
        with Path("reference.totals").open("w") as totals:
            for queries in cases:
                reference_scores(queries, target, chunks, totals)
    else:
        for queries in cases:
            measure(queries, target, chunks, action == "check")


if __name__ == "__main__":
    main(sys.argv[1])
