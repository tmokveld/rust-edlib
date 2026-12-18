import re
import subprocess
import sys
import textwrap
import unittest
import weakref
from itertools import product

import rust_edlib as ed


MODES = ("global", "prefix", "suffix", "infix")
WORD_EDGES = (63, 64, 65, 127, 128, 129)
USIZE_MAX = 2 * sys.maxsize + 1


def equal(a, b, pairs):
    return a == b or (a, b) in pairs or (b, a) in pairs


def alignment_row(query, target, mode, pairs):
    # Scalar Wagner-Fischer. Tuple ordering breaks cost ties by earliest start.
    free_start = mode in ("suffix", "infix")
    row = [(0, j) if free_start else (j, 0) for j in range(len(target) + 1)]
    for i, q in enumerate(query, 1):
        diagonal = row[0]
        row[0] = (i, 0)
        for j, t in enumerate(target, 1):
            above, left = row[j], row[j - 1]
            row[j] = min(
                (diagonal[0] + (not equal(q, t, pairs)), diagonal[1]),
                (above[0] + 1, above[1]),
                (left[0] + 1, left[1]),
            )
            diagonal = above
    return row


def optimum(query, target, mode, pairs):
    row = alignment_row(query, target, mode, pairs)
    if mode in ("global", "suffix"):
        score, start = row[-1]
        return score, ((start, len(target)),)

    score = min(row)[0]
    # Edlib omits column zero on complete query words, not from the optimum.
    omit_zero = query and target and len(query) % 64 == 0
    spans = tuple((start, j) for j, (cost, start) in enumerate(row) if cost == score and (j or not omit_zero))
    return score, spans


class IncrementalGlobalTests(unittest.TestCase):
    def test_every_prefix_against_scalar_global_scores(self):
        target = b"\xff\0" + bytes(range(256)) + b"\0"
        queries = [target[2:2 + m] for m in (65, 0, 1, 31, 32, 33, *WORD_EDGES)]
        queries += [target[:65], target[62:129] + b"\xff" + target[130:192], target[::-1]]
        rows = [alignment_row(q, target, "global", ()) for q in queries]
        prepared = ed.IncrementalGlobal(iter(queries))
        state = prepared.start()
        chunks = prepared.start()
        start = 0
        for end in range(len(target) + 1):
            if end:
                state.push(target[end - 1])
            expected = [row[end][0] for row in rows]
            self.assertEqual(state.distances(), expected, f"target[:{end}]")
            if end in (0, *WORD_EDGES, len(target)):
                chunks.extend(target[start:end])
                self.assertEqual(chunks.distances(), expected)
                start = end

    def test_owned_inputs_independent_branches_and_snapshots(self):
        class Query(str):
            pass

        query = Query("A" * 64 + "C")
        ref = weakref.ref(query)
        prepared = ed.IncrementalGlobal([query, b"A" * 64 + b"\xff", "", query])
        del query
        self.assertIsNone(ref())
        state, fresh = prepared.start(), prepared.start()
        del prepared
        state.extend("A" * 64)
        snapshot = state.distances()
        branch = state.clone()
        scratch = ed.IncrementalGlobal(["unrelated"]).start()
        scratch.extend("old target")
        scratch.clone_from(state)
        state.push("C")
        branch.push(b"\xff")
        self.assertEqual(snapshot, [1, 1, 64, 1])
        snapshot.clear()
        self.assertEqual(state.distances(), [0, 1, 65, 0])
        self.assertEqual(branch.distances(), [1, 0, 65, 1])
        self.assertEqual(fresh.distances(), [65, 65, 0, 65])
        del state, branch, fresh
        scratch.push(0)
        self.assertEqual(scratch.distances(), [1, 1, 65, 1])

    def test_empty_queries_and_empty_collection(self):
        empty = ed.IncrementalGlobal([]).start()
        empty.extend(b"AC")
        empty.push("G")
        self.assertEqual(empty.distances(), [])
        state = ed.IncrementalGlobal(["", b""]).start()
        state.extend("")
        state.extend(b"\0\xff")
        self.assertEqual(state.distances(), [2, 2])
        state.clone_from(empty)
        state.push(255)
        self.assertEqual(state.distances(), [])

    def test_invalid_queries_and_source_errors(self):
        for bad in ("AC", b"AC", 42):
            with self.subTest(bad=bad), self.assertRaises(TypeError):
                ed.IncrementalGlobal(bad)
        for bad, exc in [(42, TypeError), (bytearray(b"A"), TypeError), ("é", ValueError)]:
            source = iter(["A", bad, "B"])
            with self.assertRaisesRegex(exc, "item 1"):
                ed.IncrementalGlobal(source)
            self.assertEqual(next(source), "B")
        error = LookupError("broken source")

        def broken():
            yield b"A"
            raise error

        with self.assertRaises(LookupError) as raised:
            ed.IncrementalGlobal(broken())
        self.assertIs(raised.exception, error)

    def test_invalid_updates_leave_the_state_unchanged(self):
        with self.assertRaises(TypeError):
            ed.IncrementalGlobalState()
        prepared = ed.IncrementalGlobal([b"A", ""])
        state = prepared.start()
        state.push("A")
        for bad in (-1, 256, 1 << 100, "", b"", "AB", b"AB", "é"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                state.push(bad)
        for bad in (None, 1.5, bytearray(b"A")):
            with self.assertRaises(TypeError):
                state.push(bad)
            with self.assertRaises(TypeError):
                state.extend(bad)
        with self.assertRaises(TypeError):
            state.extend(65)
        with self.assertRaises(ValueError):
            state.extend("Aé")
        with self.assertRaises(TypeError):
            state.clone_from(prepared)
        self.assertEqual(state.distances(), [0, 1])

    def test_shared_updates_and_reciprocal_clones(self):
        # Bound the child so a lock-order regression cannot hang discovery.
        program = textwrap.dedent("""
            from concurrent.futures import ThreadPoolExecutor
            from threading import Barrier
            import rust_edlib as ed

            prepared = ed.IncrementalGlobal(["", "A" * 65])
            state = prepared.start()

            def append(_):
                state.extend("A" * 63)
                state.push(65)
                for snapshot in (state, state.clone()):
                    length, score = snapshot.distances()
                    assert score == abs(length - 65)

            barrier = Barrier(2)
            def copy(pair):
                dest, source = pair
                barrier.wait()
                for _ in range(64):
                    dest.clone_from(source)

            with ThreadPoolExecutor(max_workers=4) as pool:
                list(pool.map(append, range(64)))
                state.clone_from(state)
                assert state.distances() == [4096, 4031]
                other = ed.IncrementalGlobal(["B"]).start()
                list(pool.map(copy, [(state, other), (other, state)]))
                assert state.distances() == other.distances()
                assert state.distances() in ([4096, 4031], [1])
        """)
        subprocess.run([sys.executable, "-I", "-c", program], check=True, timeout=12)


class AlignmentTests(unittest.TestCase):
    def expand(self, cigar, alphabet):
        runs = re.findall(rf"([1-9][0-9]*)([{alphabet}])", cigar)
        self.assertEqual("".join(n + op for n, op in runs), cigar)
        previous = None
        for _, op in runs:
            self.assertNotEqual(op, previous, cigar)
            previous = op
        return "".join(op * int(n) for n, op in runs)

    def check_path(self, hit, query, target, score, pairs):
        self.assertIsInstance(hit, ed.Alignment)
        self.assertEqual((hit.query, hit.score, hit.edits), ((0, len(query)), score, score))
        ops = self.expand(hit.cigar, "=XID")
        self.assertEqual(self.expand(hit.standard_cigar, "MID"), ops.replace("=", "M").replace("X", "M"))
        start, end = hit.target
        i, j = 0, start
        for op in ops:
            if op in "=X":
                self.assertEqual(op == "=", equal(query[i], target[j], pairs))
            i += op != "D"
            j += op != "I"
        self.assertEqual((i, j, len(ops) - ops.count("=")), (len(query), end, score))

        s = hit.stats
        self.assertEqual((s.matches, s.mismatches, s.insertions, s.deletions), tuple(map(ops.count, "=XID")))
        ins, dels = hit.cigar.count("I"), hit.cigar.count("D")
        self.assertEqual((s.insertion_runs, s.deletion_runs, s.gap_opens), (ins, dels, ins + dels))
        self.assertEqual((s.aligned_columns, s.edits), (len(ops), score))
        self.assertEqual(s.identity, ops.count("=") / len(ops) if ops else None)
        self.assertEqual(s.query_coverage, 1 if query else None)
        self.assertEqual(s.target_coverage, (end - start) / len(target) if target else None)

    def check_pair(self, q, t, mode, score, spans, pairs=()):
        options = dict(mode=mode, additional_equalities=pairs, max_distance=score)
        self.assertEqual(ed.distance(q, t, **options), score)
        location = ed.locate(q, t, **options)
        self.assertIsInstance(location, ed.Location)
        alignment = ed.align(q, t, **options)
        for hit in (location, alignment):
            self.assertEqual((hit.query, hit.score), ((0, len(q)), score))
            start, end = hit.target
            self.assertTrue(0 <= start <= end <= len(t))
            if mode in ("global", "suffix"):
                self.assertEqual(hit.target, spans[0])
            if mode == "prefix":
                self.assertEqual(start, 0)
            # A single optimum need not be one of Edlib's reported ties.
            if hit.target not in spans:
                self.assertEqual(optimum(q, t[start:end], "global", pairs)[0], score)
        self.check_path(alignment, q, t, score, pairs)

        for task in ("distance", "locations", "path"):
            report = ed.align_all(q, t, task=task, **options)
            self.assertEqual((report.query, report.score), ((0, len(q)), score))
            self.assertEqual(report.ends, tuple(end for _, end in spans))
            self.assertEqual(report.locations, None if task == "distance" else spans)
            if task == "path":
                self.assertEqual(report.path.target, spans[0])
                self.check_path(report.path, q, t, score, pairs)
            else:
                self.assertIsNone(report.path)
        if score:
            options["max_distance"] = score - 1
            for op in (ed.distance, ed.locate, ed.align, ed.align_all):
                self.assertIsNone(op(q, t, **options))
            self.assertIsNone(ed.align_all(q, t, task="path", **options))
            self.assertIsNone(ed.align_all(q, t, task="distance", **options))

    def test_small_binary_inputs_including_empty_spans_and_ties(self):
        inputs = [bytes(seq) for n in range(3) for seq in product((0, 255), repeat=n)]
        for q, t, mode in product(inputs, inputs, MODES):
            with self.subTest(q=q, t=t, mode=mode):
                self.check_pair(q, t, mode, *optimum(q, t, mode, ()))

    def test_empty_prefix_reporting_around_full_words(self):
        for n, mode in product(WORD_EDGES, ("prefix", "infix")):
            for t in (b"BBB", b""):
                with self.subTest(n=n, mode=mode, t=t):
                    q = b"A" * n
                    self.check_pair(q, t, mode, *optimum(q, t, mode, ()))

    def test_direct_equalities_across_word_boundaries(self):
        pairs = ((0, 255), (255, 128))
        for n, mode in product(WORD_EDGES, MODES):
            with self.subTest(n=n, mode=mode):
                q = (b"\0\xff\0\x01" * 33)[:n]
                core = q.replace(b"\0", b"\xff")
                t = b"!!!" + core[:32] + b"\x80" + core[33:] + b"!!"
                self.check_pair(q, t, mode, *optimum(q, t, mode, pairs), pairs)

    def test_mixed_inputs_and_one_shot_equalities_are_symmetric_not_transitive(self):
        pairs = [(0, "N"), (b"N", b"\xff")]
        q, t = b"\0\xffN\0", b"NN\xff\xff"
        for a, b in ((q, t), (t, q)):
            hit = ed.align(a, b, additional_equalities=iter(pairs))
            self.assertEqual((hit.score, hit.cigar, hit.standard_cigar), (1, "3=1X", "4M"))
        self.assertEqual(ed.distance("a\0", b"A\0", additional_equalities=None), 1)
        self.assertEqual(ed.distance(b"a", "A", additional_equalities=[("A", 97)]), 0)
        alphabet = bytes(range(256))
        report = ed.align_all(alphabet, alphabet[::-1], additional_equalities=zip(range(128), reversed(alphabet)),
                              task="path", max_distance=0)
        self.assertEqual(report.path.cigar, "256=")

    def test_all_overlapping_ends_and_earliest_start_per_end(self):
        report = ed.align_all("ABA", b"AABABA", mode="infix")
        self.assertIsInstance(report, ed.OptimalAlignments)
        self.assertEqual((report.score, report.ends, report.locations), (0, (4, 6), ((1, 4), (3, 6))))
        self.assertIsNone(report.path)
        # At end 2 both A and BA cost one edit; at end 4 even ABA ties.
        report = ed.align_all(b"AA", "BABA", mode="infix", task="path")
        self.assertEqual(report.locations, ((0, 2), (1, 3), (1, 4)))
        self.assertEqual((report.path.target, report.path.cigar), ((0, 2), "1X1="))
        self.assertEqual(report.path.stats.target_coverage, 0.5)

    def test_equality_aware_location_preserves_first_end_and_earliest_start(self):
        pairs = [(ord("A"), ord("N"))]
        targets = (b"", b"N", b"BNBN", b"NNNN", b"XX", b"NNXNN", b"BBBAN", b"BNAAXN")
        for q, t in product((b"", b"A", b"AA", b"AX", b"A" * 64, b"A" * 65, b"A" * 129), targets):
            score, spans = optimum(q, t, "infix", pairs)
            for limit in (None, score, max(0, score - 1)):
                with self.subTest(query=q, target=t, cutoff=limit):
                    hit = ed.locate(q, t, mode="infix", additional_equalities=pairs, max_distance=limit)
                    if limit is not None and limit < score:
                        self.assertIsNone(hit)
                    else:
                        self.assertEqual((hit.score, hit.target), (score, spans[0]))

    def test_custom_prefix_scores_and_single_placements(self):
        pairs = ((65, 78), (78, 67))
        for length in (1, *WORD_EDGES):
            q = b"A" * length
            for t in (b"", b"C" * length, b"N" * length + b"X" * 200,
                      b"X" + b"N" * length, b"N" * (length - 1), b"NNCAN"):
                score, spans = optimum(q, t, "prefix", pairs)
                for k in (None, max(0, score - 1), score, USIZE_MAX):
                    with self.subTest(length=length, target=t, cutoff=k):
                        options = dict(mode="prefix", additional_equalities=pairs, max_distance=k)
                        expected = score if k is None or k >= score else None
                        self.assertEqual(ed.distance(q, t, **options), expected)
                        hit = ed.locate(q, t, **options)
                        if expected is None:
                            self.assertIsNone(hit)
                        else:
                            self.assertEqual(hit.score, score)
                            self.assertEqual(hit.target, spans[-1])
                            self.assertEqual(ed.align_all(q, t, **options).locations, spans)

    def test_asymmetric_global_lengths_with_symmetric_matches(self):
        q = b"ACA" * 4096
        pairs = [("N", "C"), ("N", "G")]
        for t, score in [(b"N", len(q) - 1), ("G", len(q)), ("", len(q))]:
            for a, b in [(q, t), (t, q)]:
                options = dict(additional_equalities=pairs, max_distance=score)
                self.assertEqual(ed.distance(a, b, **options), score)
                self.assertEqual(ed.distance_many(a, [b, b], **options), [score] * 2)
                self.assertEqual(list(ed.distance_iter([(a, b)], **options)), [score])
                hit = ed.locate(a, b, **options)
                self.assertEqual((hit.score, hit.query, hit.target), (score, (0, len(a)), (0, len(b))))
                self.assertIsNone(ed.distance(a, b, additional_equalities=pairs, max_distance=score - 1))

    def test_ascii_validation_ignores_subclass_length_and_includes_free_flanks(self):
        class Text(str):
            def __len__(self):
                raise AssertionError("must use the underlying Unicode length")

        self.assertEqual(ed.distance(Text("A\0"), b"A\0"), 0)
        self.assertEqual(ed.distance_many("A", [Text("A"), Text("B")]), [0, 1])
        for invalid in (Text("Aé"), Text("AΩ"), Text("A\ud800")):
            with self.assertRaisesRegex(ValueError, "ASCII"):
                ed.distance("A", invalid, mode="prefix", max_distance=0)
            with self.assertRaisesRegex(ValueError, "item 0.*ASCII"):
                ed.distance_many("A", [invalid])
            with self.assertRaisesRegex(ValueError, "ASCII"):
                ed.InfixQuery(invalid)

    def test_tied_endpoints_and_ranges_are_materialized_only_once(self):
        report = ed.align_all("A", "A" * 4096, mode="infix")
        self.assertIs(report.ends, report.ends)
        self.assertIs(report.locations, report.locations)
        self.assertEqual(report.locations[-1], (4095, 4096))
        ends_only = ed.align_all("", "AC", mode="infix", task="distance")
        self.assertEqual(ends_only.ends, (0, 1, 2))
        self.assertIsNone(ends_only.locations)

    def test_suffix_uses_longest_tie_after_a_free_flank(self):
        flank = b"!" * 4097
        self.check_pair(b"ABC", flank + b"aXBC", "suffix", 1, ((len(flank), len(flank) + 4),), ((65, 97),))

    def test_legacy_global_traceback_on_tied_embeddings(self):
        for q, t, cigar in [(b"ba", b"bbaa", "1=1D1=1D"), (b"A" * 64, b"A" * 65, "64=1D"),
                            (b"A" * 65, b"A" * 66, "65=1D")]:
            score = len(t) - len(q)
            for limit in (None, score, USIZE_MAX):
                with self.subTest(length=len(q), limit=limit):
                    report = ed.align_all(q, t, task="path", max_distance=limit)
                    self.assertEqual(report.path.cigar, cigar)
                    self.check_path(ed.align(q, t, max_distance=limit), q, t, score, ())

    def test_long_indels_in_both_directions(self):
        block = bytes(range(251))
        short, long = block * 80, (block + b"\xff") * 80
        # The embedding attains the length-difference lower bound.
        for q, t in ((short, long), (long, short)):
            self.check_pair(q, t, "global", 80, ((0, len(t)),))
            self.assertEqual(ed.distance(q, t, hint=0), 80)

    def test_hints_are_not_cutoffs(self):
        q = b"A" * 4097
        t = b"B" + b"A" * 1500 + b"B" * 1023 + b"A" * 1573 + b"B"
        # Each B requires one edit; one absorbs the mandatory gap.
        for hint in (None, 0, 1, 1024, 1025, 1026, USIZE_MAX):
            self.assertEqual(ed.distance(q, t, hint=hint, additional_equalities=iter(())), 1025)
        self.assertIsNone(ed.distance(q, t, max_distance=1024))
        self.assertEqual(ed.distance(q, t, max_distance=USIZE_MAX), 1025)
        self.assertEqual(ed.distance("", "", hint=USIZE_MAX), 0)

    def test_frozen_results_and_cached_statistics(self):
        location = ed.locate("ABCDEF", b"AB!!CD?EF")
        report = ed.align_all("ABCDEF", b"AB!!CD?EF", task="path")
        hit = report.path
        stats = hit.stats
        self.assertIsInstance(stats, ed.AlignmentStats)
        self.assertIs(hit.stats, stats)
        self.assertEqual((stats.matches, stats.deletions, stats.gap_opens, stats.identity), (6, 3, 2, 6 / 9))
        for obj, field in [(location, "target"), (report, "locations"), (hit, "score"), (stats, "matches")]:
            with self.assertRaises(AttributeError):
                setattr(obj, field, None)

    def test_invalid_sequences_and_keyword_only_options(self):
        for op in (ed.distance, ed.locate, ed.align, ed.align_all):
            with self.subTest(op=op):
                with self.assertRaises(TypeError):
                    op("A", "A", "global")
                with self.assertRaises(TypeError):
                    op(bytearray(b"A"), b"A")
                with self.assertRaises(ValueError):
                    op("A", "é")
                with self.assertRaises(ValueError):
                    op("A", "A", mode="local")
                for k in (-1, USIZE_MAX + 1):
                    with self.assertRaises(OverflowError):
                        op("A", "A", max_distance=k)
        with self.assertRaises(ValueError):
            ed.align_all("A", "A", task="location")
        for pair in [("", "A"), (b"AA", "A"), ("A", "é"), (-1, 0), (0, 256)]:
            with self.assertRaises(ValueError, msg=repr(pair)):
                ed.align("A", "A", additional_equalities=[pair])
        with self.assertRaises(TypeError):
            ed.distance("A", "A", additional_equalities=[(None, "A")])

    def test_invalid_hint_combinations(self):
        for mode in ("prefix", "suffix", "infix"):
            with self.assertRaises(ValueError):
                ed.distance("A", "A", mode=mode, hint=0)
        with self.assertRaises(ValueError):
            ed.distance("A", "A", max_distance=0, hint=0)
        with self.assertRaises(ValueError):
            ed.distance("A", "a", additional_equalities=[("a", "A")], hint=1)
        for hint in (-1, USIZE_MAX + 1):
            with self.assertRaises(OverflowError):
                ed.distance("A", "A", hint=hint)
