"""Report nonblocking time and peak heap signals from paired tools/controls.sh runs."""

import argparse
import csv
import re
from collections import Counter, defaultdict
from decimal import Decimal, InvalidOperation
from pathlib import Path
from statistics import median

ROUNDS = range(1, 10)
TIME_PERCENT, TIME_NS = 15, 500
MAD_FACTOR, SLOW_ROUNDS = 3, 7
HEAP_PERCENT, HEAP_KIB = 20, 16
LIMIT = 8

# Match controls.sh's semantic_rows, including results, across both invocations.
# Case labels alone repeat across seeds, sizes, cutoffs and read schedules.
COMMON = "case m n targets d status spans checksum queries k".split()
FIELDS = {
    "search": "case seed m n queries k d_or_hits hit_checksum".split(),
    "incremental": "case engine queries min_query_B max_query_B query_B stream_B forks reads checksum".split(),
}


def workload_key(row, fields):
    if "engine" in fields:
        if (row["engine"] not in {"distance", "scalar", "library"}
                or min(int(row[k]) for k in ("queries", "min_query_B", "max_query_B", "query_B", "stream_B")) <= 0
                or min(int(row["forks"]), int(row["reads"])) < 0):
            raise ValueError("invalid incremental workload")
    else:
        if (min(int(row[k]) for k in ("queries", "m", "n")) <= 0
                or (row["k"] != "-" and int(row["k"]) < 0)):
            raise ValueError("invalid workload size or cutoff")
        if "status" in fields:
            if (row["status"] not in {"hit", "miss"} or int(row["targets"]) <= 0
                    or min(int(row["d"]), int(row["spans"])) < 0):
                raise ValueError("invalid result or target count")
            # The driver replays successful paths; tied edits can differ.
            if row["status"] == "hit" and re.search(r"/path(/|$)|/runs$", row["case"]):
                row["checksum"] = "-"
        elif int(row["seed"]) < 0:
            raise ValueError("invalid search seed")
    return tuple(row[field] for field in fields)


def measurements(path, fields, timing):
    rounds = ROUNDS if timing else (1,)
    metrics = "calls_per_sample ns_per_call" if timing else "allocs_per_call peak_bytes retained_bytes_per_call"
    prefix = ["source", "replicate", *fields, *metrics.split()]
    samples = defaultdict(dict)
    with path.open(newline="") as file:
        reader = csv.DictReader(file, delimiter="\t")
        header = reader.fieldnames or []
        # Search and incremental append derived rates or allocation totals.
        if header[:len(prefix)] != prefix or len(set(header)) != len(header):
            raise ValueError(f"{path}: expected unique columns starting with {' '.join(prefix)}")
        for row in reader:
            try:
                if None in row or not all(row.values()):
                    raise ValueError("malformed TSV row")
                key = workload_key(row, fields)
                source, replicate = int(row["source"]), int(row["replicate"])
                if source not in (1, 2) or replicate not in rounds or (source, replicate) in samples[key]:
                    raise ValueError(f"invalid or duplicate source {source}, replicate {replicate}")
                if timing:
                    # Keep the driver's decimal precision at the threshold boundaries.
                    value = Decimal(row["ns_per_call"])
                    if not value.is_finite() or value <= 0 or int(row["calls_per_sample"]) <= 0:
                        raise ValueError("invalid call count or time")
                else:
                    value = int(row["peak_bytes"])
                    retained = Decimal(row["retained_bytes_per_call"])
                    if not 0 <= retained <= value:
                        raise ValueError("invalid retained or peak bytes")
                samples[key][source, replicate] = value
            except (ValueError, InvalidOperation) as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not samples:
        raise ValueError(f"{path}: no measurements")
    for key, pair in samples.items():
        if len(pair) != 2 * len(rounds):
            raise ValueError(f"{path}: incomplete or inconsistent measurements for {key}")
    return samples


def workload(panel, row):
    label = f"{panel} · {row['case']}"
    if panel == "incremental":
        return (f"{label} · {row['engine']} · {row['stream_B']} B · "
                f"{row['forks']} forks · {row['reads']} reads")
    query = row["m"] if row["queries"] == "1" else f"{row['queries']}×{row['m']}"
    label += f" · {query}→{row['n']} B"
    if row.get("targets", "1") != "1":
        label += f" · {row['targets']} targets"
    if row["k"] != "-":
        label += f" · k={row['k']}"
    if "seed" in row:
        label += f" · seed {row['seed']}"
    return label


def timing(samples, source):
    rounds = [samples[source, r] for r in ROUNDS]
    ns = median(rounds)
    return ns, median(abs(t - ns) for t in rounds), rounds


def rows(metric, signals, scale):
    for label, before, after, slower in signals[:LIMIT]:
        delta = after - before
        relative = f"{delta / before:+.1%}" if before else "from zero"
        rounds = f"{slower}/{len(ROUNDS)}" if slower else "—"
        print(f"| {metric} | {label} | {before / scale:,.3f} | {after / scale:,.3f} | "
              f"+{delta / scale:,.3f} ({relative}) | {rounds} |")


def report(directory, baseline, platform, panels):
    if not panels or len(set(panels)) != len(panels):
        raise ValueError("expected one or more distinct panels")
    counts = Counter()
    excluded = 0
    time, heap = [], []
    for panel in panels:
        fields = FIELDS.get(panel, COMMON)
        times = measurements(directory / f"{panel}-time.tsv", fields, timing=True)
        peaks = measurements(directory / f"{panel}-heap.tsv", fields, timing=False)
        if times.keys() != peaks.keys():
            mismatch = next(iter(times.keys() ^ peaks.keys()))
            raise ValueError(f"{panel}: time and heap workloads or results differ for {mismatch}")
        for key, samples in times.items():
            row = dict(zip(fields, key))
            # The distance engine uses rust-edlib; scalar is driver code only.
            if row.get("engine") == "scalar":
                excluded += 1
                continue
            counts[panel] += 1
            old, old_mad, before = timing(samples, 1)
            new, new_mad, after = timing(samples, 2)
            elapsed = new - old
            if (elapsed >= TIME_NS and 100 * elapsed >= TIME_PERCENT * old
                    and elapsed > MAD_FACTOR * max(old_mad, new_mad)):
                slower = sum(b > a for a, b in zip(before, after))
                if slower >= SLOW_ROUNDS:
                    time.append((workload(panel, row), old, new, slower))
            old_peak, new_peak = peaks[key][1, 1], peaks[key][2, 1]
            growth = new_peak - old_peak
            if growth >= HEAP_KIB * 1024 and 100 * growth >= HEAP_PERCENT * old_peak:
                heap.append((workload(panel, row), old_peak, new_peak, None))
        if not counts[panel]:
            raise ValueError(f"{panel}: no comparable workloads")

    time.sort(key=lambda row: row[2] / row[1], reverse=True)
    heap.sort(key=lambda row: row[2] - row[1], reverse=True)
    coverage = ", ".join(f"{n} {panel}" for panel, n in counts.items())
    print(f"## rust-edlib working tree vs {baseline} · {platform}\n")
    print(f"**Time signals: {len(time)} · Peak heap signals: {len(heap)}** · Nonblocking. "
          f"Paired workloads: {sum(counts.values())} ({coverage}).\n")
    if excluded:
        print(f"Excluded {excluded} independent scalar controls from the incremental panel.\n")
    print(f"- Median time per call: up ≥{TIME_PERCENT}% and ≥{TIME_NS} ns, "
          f"more than {MAD_FACTOR}× the larger median absolute deviation, "
          f"and slower in ≥{SLOW_ROUNDS}/{len(ROUNDS)} paired rounds.")
    print(f"- Peak live heap (one separate run per source): up ≥{HEAP_PERCENT}% and ≥{HEAP_KIB} KiB "
          "(absolute threshold only from zero).\n")
    if time or heap:
        print(f"Largest changes shown: time by percentage ({min(len(time), LIMIT)} of {len(time)}), "
              f"heap by bytes ({min(len(heap), LIMIT)} of {len(heap)}).\n")
        print(f"| Metric | Workload (query→target or stream) | {baseline} | Working | Change | Slower rounds |")
        print("|---|---|---:|---:|---:|---:|")
        rows("Time (µs)", time, 1000)
        rows("Peak (KiB)", heap, 1024)
        print()
    print("All workloads and measurements: `*-time.tsv` and `*-heap.tsv` in the release comparison artifact.\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory containing the controls TSVs")
    parser.add_argument("--baseline", required=True, help="release tag for source 1")
    parser.add_argument("--platform", required=True, help="label for the measured host")
    parser.add_argument("panels", nargs="+", help="panel names, e.g. default width search incremental")
    args = parser.parse_args()
    try:
        report(args.directory, args.baseline, args.platform, args.panels)
    except (OSError, csv.Error, ValueError) as error:
        raise SystemExit(f"Cannot assess regressions in {args.directory}: {error}") from error
