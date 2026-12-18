import struct
import sys
import unittest
from concurrent.futures import ThreadPoolExecutor

import rust_edlib as ed


def f32(value):
    return struct.unpack('f', struct.pack('f', value))[0]


def endpoint_scores(query, target, pairs=(), cost=1.0, max_overhang=0):
    """Scalar suffix DP on the whole target, independent of cutoffs and windows."""
    m = len(query)
    scores = [m]
    if not target:
        return scores

    cap = max(0, m - 1)
    if max_overhang is not None:
        cap = min(cap, max_overhang)
    cost = f32(cost)
    penalty = [int(f32(r * cost)) for r in range(cap + 1)]
    column = [i - min(i, cap) + penalty[min(i, cap)] for i in range(m + 1)]
    for t in target:
        diagonal = 0  # The leading target flank is free.
        for i, q in enumerate(query, 1):
            left = column[i]
            mismatch = q != t and (q, t) not in pairs and (t, q) not in pairs
            column[i] = min(diagonal + mismatch, column[i - 1] + 1, left + 1)
            diagonal = left
        scores.append(column[m])
    scores.extend(column[m - r] + penalty[r] for r in range(1, cap + 1))
    return scores


class IncrementalDispatchTests(unittest.TestCase):
    def test_multiword_fork(self):
        # This module also runs under QEMU with x86 features masked. Keep
        # eight distinct three-word queries so both native widths are eligible.
        prefix = b"A" * 128
        state = ed.IncrementalGlobal([prefix + bytes([i]) for i in range(8)]).start()
        state.extend(prefix)
        self.assertEqual(state.distances(), [1] * 8)
        branch = state.clone()
        state.push(0)
        branch.push(7)
        self.assertEqual(state.distances(), [0] + [1] * 7)
        self.assertEqual(branch.distances(), [1] * 7 + [0])


class InfixQueryTests(unittest.TestCase):
    def test_owned_query_and_ordered_misses(self):
        query = ed.InfixQuery(
            bytes([65, 0, 255]), additional_equalities=iter([("A", b"N"), (67, "N"), (128, 255)])
        )
        # N matches A and C, but A and C still differ.
        targets = [b"xN\0\x80!", b"C\0\xff", "", "A", b"\0\xff", b"xN\0\x80!"]
        self.assertEqual(query.distance_many(iter(targets)), [0, 1, 3, 2, 1, 0])
        scores = query.distance_many(targets, max_distance=1)
        self.assertEqual(query.distance_many([]), [])
        self.assertIsNone(query.distance(b"C\0\xff", max_distance=0))
        hits = query.endpoints(targets[0], max_distance=0)
        del query
        self.assertEqual(scores, [0, 1, None, None, 1, 0])
        self.assertEqual(hits, [(4, 0)])

    def test_overlapping_ends_keep_the_cutoff_and_restart_after_limit(self):
        query = ed.InfixQuery("AA")
        hits = [(1, 1), (2, 0), (3, 0), (4, 1)]
        for limit in (0, 2, 10, None):
            self.assertEqual(query.endpoints(b"AAAX", max_distance=1, limit=limit), hits[:limit])
        self.assertEqual(query.endpoints("", max_distance=2), [(0, 2)])
        self.assertEqual(query.endpoints("", max_distance=1), [])

    def test_scalar_scores_across_word_boundaries(self):
        for m in (0, 1, 2, 63, 64, 65, 127, 128, 129, 191):
            q = bytes(range(m))
            target = b"\xff" + q[:m // 2] + b"\xfe" + q[m // 2 + 1:] + b"\xff"
            query = ed.InfixQuery(q)
            scores = endpoint_scores(q, target)
            best = min(scores)
            self.assertEqual(query.distance_many([target, b"", q]), [best, m, 0])
            for k in (0, 1, m):
                with self.subTest(width=m, cutoff=k):
                    expected = [(end, s) for end, s in enumerate(scores) if s <= k]
                    self.assertEqual(query.endpoints(target, max_distance=k), expected)
                    self.assertEqual(query.distance(target, max_distance=k), best if best <= k else None)

    def test_multiword_scores_and_path(self):
        # Every A/G needs an edit, even in infix mode. Delete the first A
        # and substitute the others to attain the lower bound.
        q, t = b"ACGT" * 1024 + b"A", b"CNTN" * 1024
        self.assertIsNone(ed.distance(q, t, max_distance=2048))
        self.assertEqual(ed.distance(q, t, max_distance=2049), 2049)
        hit = ed.align_all(q, t, task="path", max_distance=2049).path
        self.assertEqual((hit.score, hit.query, hit.target), (2049, (0, 4097), (0, 4096)))
        s = hit.stats
        self.assertEqual((s.matches, s.mismatches, s.insertions, s.deletions), (2048, 2048, 1, 0))

        query = ed.InfixQuery(q)
        self.assertEqual(query.distance(t), 2049)
        self.assertIsNone(query.distance(t, max_distance=2048))
        self.assertEqual(query.endpoints(t, max_distance=2049), [(4095, 2049), (4096, 2049)])

    def test_shared_searches_across_python_threads(self):
        query = ed.InfixQuery("A" * 129)
        batch = ed.ShortInfixBatch(["B" * 64, "A" * 64])

        def search(offset):
            target = "X" * offset + "A" * 129
            return query.endpoints(target, max_distance=0), batch.endpoints(target, max_distance=0, limit=1)

        with ThreadPoolExecutor(max_workers=4) as workers:
            hits = list(workers.map(search, range(64)))
        self.assertEqual(hits, [([(i + 129, 0)], [(1, i + 64, 0)]) for i in range(64)])


class ShortInfixBatchTests(unittest.TestCase):
    def test_duplicate_indices_and_batch_wide_limit(self):
        batch = ed.ShortInfixBatch(iter(["AC", b"CA", "AC"]))
        self.assertEqual((len(batch), batch.query_len), (3, 2))
        hits = batch.endpoints("ACAC", max_distance=0)
        self.assertEqual(sorted(hits), [(0, 2, 0), (0, 4, 0), (1, 3, 0), (2, 2, 0), (2, 4, 0)])
        for limit in (0, 1, 4):
            self.assertEqual(batch.endpoints("ACAC", max_distance=0, limit=limit), hits[:limit])
        self.assertCountEqual(batch.endpoints(b"", max_distance=2), [(0, 0, 2), (1, 0, 2), (2, 0, 2)])
        self.assertEqual(batch.query_endpoints(2, "ACAC", max_distance=0, limit=1), [(2, 0)])
        self.assertEqual(batch.query_endpoints(2, b"ACAC", max_distance=0), [(2, 0), (4, 0)])

    def test_batch_and_selected_queries_match_scalar_suffixes(self):
        pairs = [(65, 78), (78, 67), (0, 255)]
        for m in (1, 8, 16, 31, 32, 33, 63, 64):
            count = {8: 64, 16: 32}.get(m, 17)
            target = (b"AN\0C\xff\x80ACG" * 9)[:m + count - 1]
            queries = [target[i:i + m] for i in range(count)]
            queries.append(queries[1])
            batch = ed.ShortInfixBatch(queries, additional_equalities=iter(pairs))
            rows = [endpoint_scores(q, target, pairs) for q in queries]
            for k in (0, 1, m):
                with self.subTest(width=m, cutoff=k):
                    # Different queries may interleave, but each stream is ordered.
                    streams = [[] for _ in queries]
                    for index, end, score in batch.endpoints(target, max_distance=k):
                        streams[index].append((end, score))
                    for index, row in enumerate(rows):
                        expected = [(end, s) for end, s in enumerate(row) if s <= k]
                        self.assertEqual(streams[index], expected)
                        self.assertEqual(batch.query_endpoints(index, target, max_distance=k), expected)

    def test_real_and_virtual_ends_against_full_target_scores(self):
        queries = [b"ACGT", b"TCGA", b"ACGT"]
        cases = [
            (queries, b"", 0.0, None),
            (queries, b"CG", 0.5, None),
            (queries, b"XCG", 0.25, 1),
            (queries, b"ACGT" * 5, 0.0, 0),
            ([b"A"], b"AAA", 0.0, None),
            ([b"A" * 32], b"A" * 9, 1.0, 50),
            ([b"AC" * 32, b"CA" * 32], b"AC" * 80, 0.7, 13),
            # The cost rounds to 0.7f32, then 10 * cost rounds to 7 before flooring.
            ([b"A..........", b"..........A"], b"A", 0.699999999, None),
        ]
        for width, count in ((8, 65), (16, 33), (32, 17), (64, 9)):
            word = b"ACGT" * (width // 4)
            reverse = word[::-1]
            patterns = [word if i % 3 else reverse for i in range(count)]
            cases.append((patterns, word[1:-1], 0.5, 2))
        for patterns, target, cost, cap in cases:
            m, n = len(patterns[0]), len(target)
            batch = ed.ShortInfixBatch(patterns)
            edge = ed.ShortOverhang(m, cost=cost, max_overhang=cap)
            rows = [endpoint_scores(q, target, cost=cost, max_overhang=cap) for q in patterns]
            for k in (0, 1, m, 2 * sys.maxsize + 1):
                for search, ends in [
                    (batch.overhang_prefix, range(1, min(n, m + k) + 1)),
                    (batch.overhang_suffix, range(n + 1, len(rows[0]))),
                ]:
                    with self.subTest(width=m, length=n, cutoff=k, search=search.__name__):
                        hits = search(target, edge, max_distance=k)
                        streams = [[] for _ in patterns]
                        for index, end, score in hits:
                            self.assertIn(index, range(len(patterns)))
                            streams[index].append((end, score))
                        for stream, row in zip(streams, rows, strict=True):
                            self.assertEqual(stream, [(end, row[end]) for end in ends if row[end] <= k])
                        for limit in (0, 2):
                            limited = search(target, edge, max_distance=k, limit=limit)
                            self.assertEqual(limited, hits[:limit])


class SearchArgumentTests(unittest.TestCase):
    def test_invalid_sequences_and_collections(self):
        query = ed.InfixQuery("AC")
        for invalid in ("AC", b"AC", ["AC", 42]):
            with self.subTest(invalid=invalid):
                with self.assertRaises(TypeError):
                    ed.ShortInfixBatch(invalid)
                with self.assertRaises(TypeError):
                    query.distance_many(invalid)
        with self.assertRaises(TypeError):
            ed.InfixQuery(bytearray(b"AC"))
        with self.assertRaises(ValueError):
            ed.InfixQuery("Aé")
        with self.assertRaises(ValueError):
            query.distance_many(["AC", "Ω"])
        with self.assertRaises(OverflowError):
            query.distance("AC", max_distance=-1)
        with self.assertRaises(OverflowError):
            query.distance_many([], max_distance=1 << 100)

    def test_invalid_width_stops_before_the_next_query(self):
        for prefix, invalid in [([], ""), ([], b"A" * 65), (["AC"], b"A")]:
            sentinel = object()
            source = iter([*prefix, invalid, sentinel])
            with self.assertRaisesRegex(ValueError, f"item {len(prefix)}"):
                ed.ShortInfixBatch(source)
            self.assertIs(next(source), sentinel)

    def test_invalid_widths_indices_and_costs(self):
        for queries in ([], [""], ["AC", "A"], [b"A" * 65]):
            with self.subTest(queries=queries), self.assertRaises(ValueError):
                ed.ShortInfixBatch(queries)
        for width in (0, 65):
            with self.assertRaises(ValueError):
                ed.ShortOverhang(width, cost=0.5)
        for cost in (-0.1, 1.0 + 1e-12, float("nan"), float("inf"), -float("inf")):
            with self.subTest(cost=cost), self.assertRaises(ValueError):
                ed.ShortOverhang(2, cost=cost)
        batch = ed.ShortInfixBatch(["AC"])
        for index in (-1, 1):
            with self.assertRaises(IndexError):
                batch.query_endpoints(index, "AC", max_distance=0)
        for search in (batch.overhang_prefix, batch.overhang_suffix):
            with self.assertRaises(ValueError):
                search("AC", ed.ShortOverhang(3, cost=0.5), max_distance=1)

    def test_required_keyword_cutoffs_and_limits(self):
        batch = ed.ShortInfixBatch(["AC"])
        edge = ed.ShortOverhang(2, cost=0.5)
        for search, args in [
            (ed.InfixQuery("AC").endpoints, ("AC",)),
            (batch.endpoints, ("AC",)),
            (batch.query_endpoints, (0, "AC")),
            (batch.overhang_prefix, ("AC", edge)),
            (batch.overhang_suffix, ("AC", edge)),
        ]:
            with self.subTest(search=search.__name__):
                with self.assertRaises(TypeError):
                    search(*args)
                with self.assertRaises(TypeError):
                    search(*args, 1)
                with self.assertRaises(TypeError):
                    search(*args, max_distance=None)
                with self.assertRaises(OverflowError):
                    search(*args, max_distance=-1)
                with self.assertRaises(OverflowError):
                    search(*args, max_distance=1, limit=-1)
