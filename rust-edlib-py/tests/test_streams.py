import gc
import itertools
import os
import subprocess
import sys
import textwrap
import traceback
import unittest
import weakref

import rust_edlib as ed


def snapshot(hit):
    if hit is None:
        return None
    return hit.score, hit.query, hit.target, hit.cigar, hit.stats.target_coverage


class ManyTests(unittest.TestCase):
    def test_many_and_streams_preserve_each_slot(self):
        targets = ["TTACGATACGG", b"ACGTAC", "", "ACGTNC", b"\xff\0", "ACGTA"] * 19
        q = b"ACGTAC"
        for mode in ("global", "prefix", "suffix", "infix"):
            for pairs in ([], [(b"A", "N")]):
                with self.subTest(mode=mode, pairs=pairs):
                    options = dict(mode=mode, max_distance=1, additional_equalities=pairs)
                    expected = [snapshot(ed.align(q, t, **options)) for t in targets]
                    scores = [h and h[0] for h in expected]
                    self.assertEqual(ed.distance_many(q, iter(targets), **options), scores)
                    self.assertEqual(list(map(snapshot, ed.align_many(q, iter(targets), **options))), expected)
                    stream = {"mode": mode, "max_distance": 1, "batch_size": 13, "batch_bytes": 64}
                    results = ed.distance_iter(((q, t) for t in targets), additional_equalities=iter(pairs), **stream)
                    self.assertEqual(list(results), scores)
                    paths = ed.align_iter([[q, t] for t in targets], additional_equalities=iter(pairs), **stream)
                    self.assertEqual(list(map(snapshot, paths)), expected)

    def test_infix_length_rejection_keeps_inclusive_hits_and_empty_targets(self):
        q = bytes(range(256))
        for equalities in (None, [(0, 255)]):
            options = {"mode": "infix", "additional_equalities": equalities, "max_distance": 1}
            short = [b"", q[:-2], b"A"]
            self.assertEqual(ed.distance_many(q, short, **options), [None] * 3)
            self.assertEqual(ed.distance_many(q, short + [q[:-1], q], **options), [None] * 3 + [1, 0])
            self.assertEqual(list(ed.distance_iter(((q, t) for t in short), **options)), [None] * 3)
            self.assertEqual(ed.distance_many(b"", short, **options), [0] * 3)
            self.assertEqual(ed.distance_many(b"A", [b"", b""], **options), [1, 1])

    def test_eager_paths_keep_lengths_across_blocks(self):
        targets = ["AC", "ACG", "TT", b"TTAC"] * 4097
        paths = ed.align_many("AC", iter(targets), mode="infix", max_distance=0)
        self.assertEqual([h and h.stats.target_coverage for h in paths], [1, 2 / 3, None, 0.5] * 4097)
        self.assertEqual(ed.distance_many("AC", targets, mode="infix", max_distance=0), [0, 0, None, 0] * 4097)

    @unittest.skipUnless(hasattr(os, "fork"), "requires POSIX fork")
    def test_inherited_pool_is_not_used_after_fork(self):
        # Isolate the pool and bound both the child and the outer process: a
        # regression must fail the test rather than hang the entire test run.
        program = textwrap.dedent("""
            import os
            import signal
            import rust_edlib as ed

            targets = ["AC", "TT", "AC"]
            options = dict(max_distance=0)
            query = ed.InfixQuery("AC")
            stream = ed.distance_iter(targets * 2, reference="AC", batch_size=3, **options)
            expected = [0, None, 0]
            assert [next(stream) for _ in targets] == expected
            child = os.fork()
            if child == 0:
                signal.alarm(5)
                assert list(stream) == expected
                assert ed.distance_many("AC", targets, **options) == expected
                assert query.distance_many(targets, **options) == expected
                paths = ed.align_many("AC", targets, **options)
                assert [p and p.cigar for p in paths] == ["2=", None, "2="]
                paths = ed.align_iter(zip(targets, targets), **options)
                assert [p.score for p in paths] == [0, 0, 0]
                os._exit(0)
            assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == 0
            assert list(stream) == expected
        """)
        for workers in ("1", "2"):
            with self.subTest(workers=workers):
                subprocess.run([sys.executable, "-I", "-c", program], check=True, timeout=12,
                               env={**os.environ, "RAYON_NUM_THREADS": workers})

    def test_shared_target_and_hints(self):
        queries = [b"ACGTAC", "ACGATAC", "", b"\xff", "ACGAT"]
        target = "TTACGATACGG"
        for mode in ("global", "prefix", "suffix", "infix"):
            options = dict(mode=mode, max_distance=2)
            expected = [snapshot(ed.align(q, target, **options)) for q in queries]
            paths = ed.align_iter(iter(queries), reference=target, batch_size=2, **options)
            self.assertEqual(list(map(snapshot, paths)), expected)
            scores = ed.distance_iter(queries, reference=target, batch_size=2, **options)
            self.assertEqual(list(scores), [h and h[0] for h in expected])
        self.assertEqual(ed.distance_many("AC", ["TT", b"AC", ""], hint=0), [2, 0, 2])
        self.assertEqual(list(ed.distance_iter(["TT", b"AC", ""], reference="AC", hint=0)), [2, 0, 2])

    def test_eager_validation_and_generator_exceptions(self):
        error = LookupError("no more records")

        def broken():
            yield b"\0"
            raise error

        for op in (ed.distance_many, ed.align_many):
            self.assertEqual(op("", []), [])
            for records in ("AC", b"AC", 42):
                with self.assertRaises(TypeError):
                    op("AC", records)
            with self.assertRaisesRegex(ValueError, "item 1.*ASCII"):
                op("AC", iter(["AC", "é"]))
            with self.assertRaisesRegex(TypeError, "item 1"):
                op("AC", [b"T", object()])
            with self.assertRaises(ValueError):
                op("", [], mode="local")
            with self.assertRaises(LookupError) as raised:
                op("AC", broken())
            self.assertIs(raised.exception, error)
        def broken_pairs():
            yield "C", "N"
            raise error

        with self.assertRaises(LookupError) as raised:
            ed.distance_many("AC", [], additional_equalities=broken_pairs())
        self.assertIs(raised.exception, error)


class StreamTests(unittest.TestCase):
    def test_validates_options_before_pulling(self):
        for op in (ed.distance_iter, ed.align_iter):
            for records in ("AC", b"AC", 3):
                with self.assertRaises(TypeError):
                    op(records)
            for options in [dict(batch_size=0), dict(batch_bytes=-1), dict(mode="local"),
                            dict(reference="é"), dict(additional_equalities=[("A", "")])]:
                with self.assertRaises(ValueError):
                    op([], **options)
            for options in [dict(batch_size=1 << 100), dict(max_distance=-1)]:
                with self.assertRaises(OverflowError):
                    op([], **options)
        with self.assertRaises(ValueError):
            ed.distance_iter([], mode="infix", hint=1)
        with self.assertRaises(TypeError):
            ed.align_iter([], reference=bytearray(b"AC"))

    def test_record_and_byte_limits_without_lookahead(self):
        pulled = []

        def pairs():
            for n in itertools.count():
                if n >= 6:
                    self.fail("read past two batches")
                pulled.append(n)
                yield "", ""

        stream = ed.distance_iter(pairs(), batch_size=3)
        self.assertIs(iter(stream), stream)
        self.assertEqual(pulled, [])
        self.assertEqual(next(stream), 0)
        self.assertEqual(pulled, [0, 1, 2])
        self.assertEqual([next(stream), next(stream)], [0, 0])
        self.assertEqual(pulled, [0, 1, 2])
        self.assertEqual(next(stream), 0)
        self.assertEqual(len(pulled), 6)

        records = iter([("A", "T"), ("AC", "AC"), ("T", "T")])
        paths = ed.align_iter(records, batch_bytes=3)
        self.assertEqual(next(paths).score, 1)
        self.assertEqual(next(records), ("T", "T"))
        self.assertEqual(next(paths).cigar, "2=")
        queries = iter(["AC", b"GT", "TT"])
        stream = ed.distance_iter(queries, reference=b"ACGT" * 50, batch_bytes=4, mode="infix")
        self.assertEqual(next(stream), 0)
        self.assertEqual(next(queries), "TT")
        self.assertEqual(next(stream), 0)

    def test_bad_items_follow_the_valid_prefix_and_close_the_stream(self):
        for bad, kind in [
            ((), TypeError), ("AC", TypeError), (b"AC", TypeError), (42, TypeError),
            (["A"], TypeError), (("A", "B", "C"), TypeError), (("é", "A"), ValueError),
            (("A", bytearray(b"A")), TypeError), (("A", "\ud800"), ValueError),
        ]:
            with self.subTest(bad=bad):
                source = iter([("A", "A")] * 3 + [bad, ("C", "T")])
                stream = ed.distance_iter(source, batch_size=2)
                self.assertEqual(list(itertools.islice(stream, 3)), [0, 0, 0])
                with self.assertRaisesRegex(kind, "item 3"):
                    next(stream)
                self.assertEqual(list(stream), [])
                self.assertEqual(next(source), ("C", "T"))
        paths = ed.align_iter([b"AC", "TT", None], reference="AC", max_distance=0)
        self.assertEqual(next(paths).cigar, "2=")
        self.assertIsNone(next(paths))
        with self.assertRaisesRegex(TypeError, "item 2 query"):
            next(paths)

    def test_nested_iterators_keep_order_and_only_pull_three_parts(self):
        class Reversed(tuple):
            def __iter__(self):
                return reversed(self)

        pairs = [Reversed(("TA", "A")), ("TA", "A"), iter([b"A", "TA"])]
        self.assertEqual(list(ed.distance_iter(pairs, mode="infix")), [0, 1, 0])
        parts = iter(["A", "T", "A", "T"])
        with self.assertRaisesRegex(TypeError, "item 0"):
            next(ed.distance_iter([parts]))
        self.assertEqual(next(parts), "T")

    def test_malformed_pair_iterator_is_annotated_without_consuming_later_records(self):
        class BadPair:
            def __iter__(self):
                return []

        source = iter([("A", "A"), BadPair(), ("T", "A")])
        stream = ed.distance_iter(source)
        self.assertEqual(next(stream), 0)
        with self.assertRaises(TypeError) as raised:
            next(stream)
        self.assertIn("item 1", " ".join(raised.exception.__notes__))
        self.assertEqual(next(source), ("T", "A"))
        self.assertEqual(list(stream), [])
        with self.assertRaises(TypeError) as raised:
            ed.distance("A", "A", additional_equalities=[BadPair()])
        self.assertIn("item 0", " ".join(raised.exception.__notes__))

    def test_exception_during_pair_iteration_preserves_identity_and_index(self):
        problem = LookupError("decoding the target")

        def pair():
            yield "A"
            raise problem

        stream = ed.align_iter([("A", "T"), pair()])
        self.assertEqual(next(stream).score, 1)
        with self.assertRaises(LookupError) as raised:
            next(stream)
        self.assertIs(raised.exception, problem)
        self.assertIn("item 1", " ".join(problem.__notes__))

    def test_source_and_pair_exceptions_retain_identity_and_traceback(self):
        problem = TypeError("decoder failed")

        class BrokenPair:
            def __iter__(self):
                raise problem

        def broken():
            yield "A", "T"
            raise problem

        for records, frame in [(broken(), "broken"), ([("A", "T"), BrokenPair()], "__iter__")]:
            stream = ed.align_iter(records, max_distance=0)
            self.assertIsNone(next(stream))
            try:
                next(stream)
            except TypeError as exc:
                self.assertIs(exc, problem)
                self.assertIn(frame, [entry.name for entry in traceback.extract_tb(exc.__traceback__)])
            else:
                self.fail("lost iterator error")
            self.assertEqual(list(stream), [])
        problem = StopIteration("not outer exhaustion")
        with self.assertRaisesRegex(TypeError, "item 0") as raised:
            next(ed.distance_iter([BrokenPair()]))
        self.assertIs(raised.exception.__cause__, problem)

    def test_partial_and_cyclic_streams_release_the_source(self):
        closed = []

        def records():
            try:
                yield from itertools.repeat(b"ACGT", 8)
            finally:
                closed.append(True)

        stream = ed.align_iter(records(), reference="ACGT", batch_size=4)
        saved = next(stream)
        self.assertFalse(closed)
        del stream
        self.assertTrue(closed)
        self.assertEqual(saved.cigar, "4=")

        def make_cycle(fail):
            def pairs():
                owner = stream
                yield "A", "A"
                if fail:
                    raise RuntimeError(owner)
                yield "T", "T"

            source = pairs()
            stream = ed.distance_iter(source, batch_size=2 if fail else 1)
            next(stream)
            return weakref.ref(source)

        for fail in (False, True):
            ref = make_cycle(fail)
            gc.collect()
            self.assertIsNone(ref())
