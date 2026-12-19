import csv
import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from tools.regressions import report


class RegressionReport(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)

    def render(self, rows, panel="default", fields="case m n targets d status spans checksum queries k"):
        for mode, metrics, rounds in [("time", "calls_per_sample ns_per_call", 9),
                                      ("heap", "allocs_per_call peak_bytes retained_bytes_per_call", 1)]:
            with (self.directory / f"{panel}-{mode}.tsv").open("w", newline="") as file:
                writer = csv.writer(file, delimiter="\t")
                writer.writerow(("source", "replicate", *fields.split(), *metrics.split()))
                # Reversing one source makes pairing by position give the wrong answer.
                for source in (1, 2):
                    for r in (range(1, rounds + 1) if source == 1 else range(rounds, 0, -1)):
                        for key, ns, peak in rows(source, r, mode):
                            values = (64 // source, ns) if mode == "time" else (int(peak > 0), peak, 0)
                            writer.writerow((source, r, *key.split(), *values))
        output = io.StringIO()
        with redirect_stdout(output):
            report(self.directory, "v0.11.0", "ubuntu-24.04", [panel])
        return output.getvalue()

    def test_repeated_labels_and_time_filters(self):
        def rows(source, r, mode):
            prefix = "infix/dense/bounded 2 2048 4096 1"
            old = 1500 if r == 1 else 1000
            new = 1000 if r == 9 else 1500
            yield f"{prefix} 192 Some(0) -", old if source == 1 else new, 0
            # Same median change, but only six slower rounds.
            yield f"{prefix} 448 Some(0) -", 1500 if source == 2 and r <= 6 else 1000, 0
            # Exactly 3× the current MAD is not enough.
            noisy = 2400 if r < 5 else 2600 if r == 5 else 2800
            yield f"{prefix} 768 Some(0) -", 2000 if source == 1 else noisy, 0

        text = self.render(rows, "search", "case seed m n queries k d_or_hits hit_checksum")
        self.assertIn("Paired workloads: 3", text)
        self.assertIn("Time signals: 1", text)
        self.assertIn("k=192 · seed 2", text)
        self.assertIn("| 7/9 |", text)

    def test_tied_edits_and_heap_thresholds(self):
        def rows(source, r, mode):
            for case, before, after in [("path/k=d", 0, 16384), ("runs", 81920, 98304),
                                        ("path", 81921, 98305)]:
                yield f"shared/{case} 256 256 1 4 hit 1 {source:016x} 1 4", 2000, before if source == 1 else after

        text = self.render(rows)
        self.assertIn("Peak heap signals: 2", text)
        self.assertIn("from zero", text)
        self.assertIn("+20.0%", text)

    def test_only_library_code_contributes_signals(self):
        def rows(source, r, mode):
            for engine in ("distance", "library", "scalar"):
                ns = 2000 if source == 2 and engine == "scalar" else 1000
                yield f"similar-64x4/linear {engine} 4 64 64 256 64 0 1 0000000000000001", ns, 0

        fields = "case engine queries min_query_B max_query_B query_B stream_B forks reads checksum"
        text = self.render(rows, "incremental", fields)
        self.assertIn("Time signals: 0", text)
        self.assertIn("Paired workloads: 2", text)

    def test_rejects_distinct_time_and_heap_fixtures(self):
        def rows(source, r, mode):
            k = 5 if mode == "time" else 6
            yield f"shared/bound 256 256 1 4 hit 0 0000000000000001 1 {k}", 1000, 0

        with self.assertRaisesRegex(ValueError, "time and heap"):
            self.render(rows)

    def test_rejects_missing_duplicate_or_inconsistent_measurements(self):
        for error in ("missing", "duplicate", "checksum", "nonfinite"):
            def rows(source, r, mode):
                bad = source == 2 and r == 9
                checksum = 2 if bad and error == "checksum" else 1
                ns = "NaN" if bad and error == "nonfinite" else 1000
                row = f"shared/path/k=d-1 256 256 1 4 miss 0 {checksum:016x} 1 3", ns, 0
                if not bad or error != "missing":
                    yield row
                if bad and error == "duplicate":
                    yield row

            with self.subTest(error=error), self.assertRaises(ValueError):
                self.render(rows)
