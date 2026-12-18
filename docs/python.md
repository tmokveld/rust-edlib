# Python alignment and substring search

Install `rust-edlib` with `python -m pip install rust-edlib` or `uv add rust-edlib`. Import it as `rust_edlib`. The wheels use the CPython 3.11 stable ABI and need no other Python packages. Use a standard GIL-enabled CPython 3.11 or newer.

The wheel includes the project's MIT license and third-party notices in its `.dist-info/licenses/` directory. Keep these files with the native extension if you redistribute it.

## Choose the result you need

Each substitution, insertion or deletion costs one edit. Pass the query first, then the target. Both can be `bytes` or ASCII `str`, in any combination. Bytes are literal and case-sensitive, including NUL and values above 127. Encode other text yourself: all offsets count **bytes**, not Unicode characters. Every range is zero-based and half-open, so `target[start:end]` selects exactly the reported span.

| `mode` | Part of the target aligned to the whole query |
| --- | --- |
| `"global"` (default) | Entire target |
| `"prefix"` | Beginning, starting at zero |
| `"suffix"` | End, ending at the target length |
| `"infix"` | Any substring |

An empty prefix, suffix or substring is allowed. `max_distance` is an **inclusive** cutoff. Omit it or pass `None` for an unrestricted search. A miss returns `None`, distinct from a zero score or an empty alignment.

```python
import rust_edlib as ed

assert ed.distance("CAG", b"CAGCAA") == 3
assert ed.distance("CAG", "CAGCAA", mode="prefix") == 0
assert ed.distance("CAG", "CAGCAA", mode="suffix", max_distance=0) is None
ref = b"TTATGTT"
hit = ed.locate("ACG", ref, mode="infix", max_distance=1)
assert hit is not None and hit.score == 1
assert ref[slice(*hit.target)] == b"ATG"
```

`distance` computes a score without traceback. `locate` adds one optimal placement without a path. `align` returns one coalesced edit path. All three accept `mode`, `max_distance` and `additional_equalities` as keyword-only options. The `distance`, `distance_many` and `distance_iter` functions also accept `hint` for unrestricted, literal global scoring. A hint estimates the total distance, including the length difference. Even a low estimate returns the exact score. Do not combine a hint with a cutoff, a different mode or extra equality pairs.

```python
import rust_edlib as ed

assert ed.distance("ACGT", "AGGGA", hint=1) == 3
pairs = [("A", b"N"), (b"N", "C"), (0, 255)]
assert ed.distance(b"N\0", b"A\xff", additional_equalities=pairs) == 0
assert ed.distance("A", "C", additional_equalities=pairs) == 1
```

Each equality joins two single bytes, expressed as one-byte `bytes`, one-character ASCII strings or integers from 0 through 255. Equality is symmetric and reflexive but does not chain. There is no implicit DNA alphabet or case folding. Extra pairs also work with batches, streams, `InfixQuery` and `ShortInfixBatch`.

## Read a path

```python
import rust_edlib as ed

hit = ed.align("ACGTAC", b"TTACGATACGG", mode="infix")
assert (hit.score, hit.query, hit.target) == (1, (0, 6), (2, 9))
assert (hit.cigar, hit.standard_cigar) == ("3=1D3=", "3M1D3M")
assert hit.edits == hit.stats.edits == 1
assert (hit.stats.identity, hit.stats.target_coverage) == (6 / 7, 7 / 11)
assert ed.align("ACGT", "AGGT").standard_cigar == "4M"
```

Extended CIGAR uses `=` for a match (including an extra equality), `X` for a substitution, `I` for query-only bytes and `D` for target-only bytes. Standard CIGAR merges adjacent `=` and `X` into `M`. Free flanks are absent. An empty path has CIGAR `""`.

`Location` and `Alignment` are immutable and own their results. `Alignment.stats` computes and caches counts for the selected path:

- `matches`, `mismatches`, `insertions` and `deletions` count bytes in `=`, `X`, `I` and `D`. `edits` is the sum of the last three, equal to `score`. `aligned_columns` includes all four.
- `insertion_runs` and `deletion_runs` count contiguous runs of each kind. Their sum is `gap_opens`.
- `identity` is matches divided by aligned columns, including gaps. `query_coverage` and `target_coverage` divide each aligned length by the corresponding **full** input length. A zero denominator gives `None`.

## Collect tied optimal ends

`align_all` follows Edlib's reporting rules. Its default task, `"locations"`, returns the score, query range, exclusive `ends` and corresponding target `locations`. Use `task="distance"` for the score and ends without starts, or `task="path"` to also recover **one** `Alignment` for the first location. Unrequested `locations` and `path` are `None`. The entire result is `None` on a cutoff miss.

```python
import rust_edlib as ed

report = ed.align_all("AC", "TACGAC", mode="infix", task="path")
assert report.ends == (3, 6)
assert report.locations == ((1, 3), (4, 6))
assert report.path is not None and report.path.target == (1, 3)
assert report.path.cigar == "2="
empty = ed.align_all("", "AC", mode="infix")
assert empty.locations == ((0, 0), (1, 1), (2, 2))
```

Ends increase, with the earliest optimal start for each infix end. A suffix tie chooses the longest suffix. With a nonempty target and a positive query length divisible by 64, Edlib omits offset zero from tied prefix and infix reports. This reporting rule does not change the optimum or prepared endpoint enumeration. `align` and `locate` need not select the first reported tie; even for the same span, an optimal `align` path may differ from the `align_all` traceback. Use `align_all` when the reporting order matters, not to enumerate every possible edit script.

Each requested tuple (`ends` or `locations`) is built on first access and retained by the report. For many ties, use `task="distance"` if you need only the ends, or `locate` if you need just one span.

With extra equalities, `locate` selects the longest optimal prefix in prefix mode and the first reported location in infix mode. Neither `distance` nor `locate` stores the other tied ends or copies the inputs to reverse them.

## Batches and streams

For one query against many independent targets, `distance_many` and `align_many` consume the iterable up front and return a list. For infix scores, `distance_many` reuses query masks when appropriate. Each input has its own output slot, including cutoff misses.

```python
import rust_edlib as ed

targets = ["AC", b"AT", "TT"]
assert ed.distance_many("AC", iter(targets), max_distance=1) == [0, 1, None]
paths = ed.align_many("AC", targets, max_distance=1)
assert [p.cigar if p is not None else None for p in paths] == ["2=", "1=1X", None]
```

For bounded input consumption use `distance_iter` or `align_iter`. Supply an iterable of `(query, target)` pairs, or pass `reference=` and supply **queries only**. The shared reference is always the target. To stream one query over many targets, generate `(query, t)` pairs.

```python
import rust_edlib as ed

pairs = zip(["ACGT", "TT", b"\xff\0"], ["ACG", b"CC", b"\xff\0"], strict=True)
assert list(ed.distance_iter(pairs, max_distance=1, batch_size=2)) == [1, None, 0]
reads = (q for q in ["AC", "GG", b"TAC"])
hits = ed.align_iter(reads, reference="TTAC", mode="infix", max_distance=0)
assert [h.target if h is not None else None for h in hits] == [(2, 4), None, (1, 4)]
```

- Creating a stream validates options and obtains the iterator without pulling records. A pull fills at most `batch_size=1024` records, stopping earlier once it reaches `batch_bytes=1048576` bytes. Both settings must be positive. The byte count includes both sequences except a shared reference. A record can cross the threshold; it is never split. Empty records count toward the record limit. There is no background prefetch. Use `batch_size=1` for minimal read-ahead.
- Native work releases the GIL. Batches use the Rayon pool and preserve input order. Set `RAYON_NUM_THREADS` to a positive worker count before starting Python, for example `1` when running several worker processes.
- For multiprocessing, prefer `spawn` or `forkserver`. If a process forks after the parent has used the Rayon pool, the child inherits the pool but not its worker threads. The child runs batches serially instead of waiting for those workers. This does not make it safe to fork while other threads are active.
- The byte threshold is not a memory limit. Allow for the source, shared data, per-worker scratch, tracebacks and current batch of results. `list(stream)` keeps every result. Dropping a partial iterator releases its source and buffered results, but cannot put consumed records back.
- Wrong input types raise `TypeError`; non-ASCII text or invalid modes raise `ValueError`. Negative or oversized unsigned distances and dimensions beyond native limits raise `OverflowError`. Don't pass a single string or byte sequence where records are expected. Invalid records identify their zero-based index. A stream delivers preceding results, raises the error, then stays exhausted. Source and nested iterator exceptions propagate. Errors reading a pair carry the index in an exception note (`__notes__`); `StopIteration` raised while creating a pair iterator becomes an indexed `TypeError` with the original cause.

## Scoring a growing target

Use `IncrementalGlobal` when several fixed queries need a score after each new byte or chunk of one target. It consumes an iterable of `bytes` or ASCII `str` once. Queries can have different lengths, repeat or be empty. An empty collection gives an empty result. Bytes compare literally.

`start()` returns an independent `IncrementalGlobalState` at the empty target. Each call to `distances()` returns a new list in query order. Scores are global distances to the **entire target so far**, so they can rise again after an exact match.

```python
import rust_edlib as ed

prepared = ed.IncrementalGlobal(["ACG", b"ACT", ""])
state = prepared.start()
assert state.distances() == [3, 3, 0]
state.extend("AC")
branch = state.clone()
state.push(b"G")
branch.push("T")
assert state.distances() == [0, 1, 3]
assert branch.distances() == [1, 0, 3]

branch.clone_from(state)
branch.push(0)
assert branch.distances() == [1, 2, 4]
assert state.distances() == [0, 1, 3]
```

`push` takes an integer from 0 through 255 (as yielded by iterating over `bytes`), a one-byte `bytes` object or one ASCII character. Prefer `extend` with `bytes` or ASCII `str` when you only need a score after a chunk. It releases the GIL during scoring.

`clone()` branches without replaying the target. `clone_from(other)` replaces the destination's queries and current prefix, reusing storage when possible, even if the states started from different preparations. Each state keeps its prepared queries alive and needs no copy of the target. Independent states can run in separate threads. Calls on one state are synchronized; use separate states when the order of concurrent updates matters.

## Prepare a substring search

`InfixQuery` keeps the query and its equality masks alive. Score calls can run concurrently; `endpoints` serializes access to reusable scratch on that instance. Unlike `align_all`, it lists **every** qualifying `(exclusive_end, score)`, including overlaps and worse scores after an exact match. Each score is the minimum distance to a suffix of `target[:end]`. End zero qualifies when the cutoff reaches the query length.

```python
import rust_edlib as ed

query = ed.InfixQuery("AA")
assert query.distance("BAA") == 0
assert query.distance_many(["AAA", "AX", ""], max_distance=1) == [0, 1, None]
assert query.endpoints("AAAX", max_distance=1) == [(1, 1), (2, 0), (3, 0), (4, 1)]
assert query.endpoints("AAAX", max_distance=0, limit=1) == [(2, 0)]
```

For multiple queries of the same width (1–64 bytes), `ShortInfixBatch` prepares them together. The batch must be nonempty. Hits are `(query_index, exclusive_end, score)` triples. Duplicate queries keep their original indices. Ends increase within each query, but queries can interleave. `query_endpoints` selects a single zero-based lane without rebuilding it.

```python
import rust_edlib as ed

batch = ed.ShortInfixBatch(["AC", b"CA"])
assert sorted(batch.endpoints("ACAC", max_distance=0)) == [(0, 2, 0), (0, 4, 0), (1, 3, 0)]
assert batch.query_endpoints(1, "ACAC", max_distance=0) == [(3, 0)]
```

Endpoint and overhang methods return lists. A dense search can produce one hit per boundary per query. Pass `limit=` to stop the native scan after that many hits **in total**, not per query. Zero returns an empty list. Each call starts a fresh scan.

### Discount overhanging bytes

Prepare `ShortOverhang` for the batch width. Each end separately charges `floor(r * cost)` in single precision for `r` bytes past the edge. The cost must be finite and between zero and one. `max_overhang` caps each side at the given count or the query length minus one, whichever is smaller. Omitting the cap permits the latter; zero disables clipping.

```python
import rust_edlib as ed

batch = ed.ShortInfixBatch(["ACGT"])
edge = ed.ShortOverhang(batch.query_len, cost=0.5, max_overhang=1)
assert batch.overhang_prefix("CGT", edge, max_distance=0) == [(0, 3, 0)]
assert batch.overhang_suffix("CG", edge, max_distance=0) == [(0, 3, 0)]
```

Pass the **whole target**. `overhang_prefix` allows a left overhang at real ends from 1 through `min(len(target), batch.query_len + max_distance)`. Use ordinary `endpoints` for later real ends, skipping the region already covered. `overhang_suffix` reports only virtual ends `len(target) + r` for a positive right overhang, also allowing a left overhang. In the second example, the virtual end is 2 + 1; the two one-byte penalties each round to zero. Neither method reports hits for an empty target.

## Differences from Python edlib

This is not a drop-in replacement for `edlib.align`. Import `rust_edlib`, use `global`, `prefix` or `infix` instead of NW, SHW or HW, and use `suffix` for a right-anchored search. Pass `max_distance` instead of `k` and `additional_equalities` instead of `additionalEqualities`. Results are immutable objects rather than dictionaries. Ends are **exclusive**, not inclusive, and misses are `None`, not a distance of −1. Use `align_all` for the upstream-style distance/locations/path task split. Scoring is unit-cost only; there are no affine gaps or local alignments.

## Build locally

From the repository root, use a standard CPython environment, Rust 1.91.1 or newer and the platform linker. The Python workspace has its own toolchain and lockfile. Do not set `CC=false` or `CXX=false` for this build. The parent library still builds separately on Rust 1.89.0 without dependencies.

```sh
rustup toolchain install 1.91.1 --profile minimal
python -m venv .venv
. .venv/bin/activate
python -m pip install ./rust-edlib-py
python -m unittest discover -s rust-edlib-py/tests
```

To produce a wheel and source archive locally, install `maturin` (1.12 or later, below 2), change into `rust-edlib-py` and run `maturin build --release --locked` and `maturin sdist`.

Wheels can accelerate multiword global scores and paths, `InfixQuery` scores and endpoints, and `ShortInfixBatch` scans including both overhang methods. Wheels include NEON on standard little-endian ARM64 targets. On x86-64 the extension checks CPU and OS support for AVX2 and AVX-512F at runtime. The 8- and 16-bit AVX-512 batch kernels also require AVX-512BW. Without BW, short queries can still use wider AVX-512F lanes or AVX2. Other inputs and unsupported CPUs use portable Rust. Build without native CPU flags when distributing wheels.
