# rust-edlib

[![crates.io](https://img.shields.io/crates/v/rust-edlib.svg)](https://crates.io/crates/rust-edlib)
[![PyPI](https://img.shields.io/pypi/v/rust-edlib.svg)](https://pypi.org/project/rust-edlib/)
[![docs.rs](https://docs.rs/rust-edlib/badge.svg)](https://docs.rs/rust-edlib)
[![CI](https://github.com/tmokveld/rust-edlib/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/tmokveld/rust-edlib/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/tmokveld/rust-edlib/blob/main/LICENSE)

rust-edlib is a native Rust library for pairwise sequence alignment and approximate string matching on byte slices. It computes exact Levenshtein edit distance: each insertion, deletion or substitution costs one edit. You can set an inclusive edit limit in all four modes: global, prefix, suffix and infix.

[Rust API](#rust-api) · [Python](#python) · [C and C++](#c-and-c) · [Alignment proofs](docs/proofs/README.md) · [Benchmarks](#benchmark-results) · [Related projects](#related-projects)

## Common use cases

- **DNA sequence alignment:** [Compare two sequences](#comparing-a-read-with-a-reference) or [get a CIGAR string](#reading-the-edit-path) showing where they differ.
- **Read mapping:** Given a candidate reference window, [locate a read within it](#finding-a-read-in-a-longer-reference) or [report every end position tied for the best score](#finding-all-optimal-ends).
- **Fuzzy string matching:** [Set an edit limit](#setting-an-edit-limit) to reject distant matches. For UTF-8 text, edits count bytes, not characters.

## Add to your project

Install [rust-edlib](https://crates.io/crates/rust-edlib) from crates.io:

```sh
cargo add rust-edlib
```

rust-edlib requires Rust 1.89.0 or newer. The default build uses only safe Rust and has no dependencies. Browse the [API reference on docs.rs](https://docs.rs/rust-edlib).

Enable the CPU features you want to ship together:

```sh
cargo add rust-edlib --features avx2
cargo add rust-edlib --features avx2,avx512
cargo add rust-edlib --features avx2,avx512,neon
```

All three backends can accelerate incremental global scoring, multiword global scores and traceback, prepared infix searches and short batches, including prefix and suffix overhangs. Incremental scoring uses literal byte equality; the other operations also support custom equalities.

- On x86-64, `avx2` and `avx512` check CPU and OS support at runtime. AVX-512F suffices for the main kernels. Byte and halfword batches also check for AVX-512BW; without it, wider lanes still work. A small batch, narrow band or short trace can use AVX2 even on an AVX-512 CPU.
- On ARM64, `neon` requires a Rust target that guarantees NEON. Kernels that pack adjacent words of one alignment require little-endian 64-bit targets and use separate carry paths for dense and sparse masks. Incremental scoring packs independent queries instead, so its 64-bit NEON kernel has no little-endian restriction.

Short inputs, narrow active bands and unsupported CPUs can use portable Rust. No native compiler flags are needed. The Python wheels and C SDK enable all three features.

## C and C++

The [C SDK](docs/c-api.md) provides a C99 header, shared and static libraries, CMake targets and pkg-config files. Use `rust_edlib_score` for distance, `rust_edlib_locate` for one range, `rust_edlib_align` for a path or `rust_edlib_align_all` for Edlib's reported ties. The SDK ships examples for [alignment](rust-edlib-c/examples/alignment.c), [substring search](rust-edlib-c/examples/search.c) and [scoring a growing target](rust-edlib-c/examples/incremental.c).

Build locally with Rust 1.91.1 and a native C toolchain:

```sh
cmake -S rust-edlib-c -B rust-edlib-c/target/build -DCMAKE_BUILD_TYPE=Release
cmake --build rust-edlib-c/target/build --config Release
cmake --install rust-edlib-c/target/build --config Release --prefix "$PWD/rust-edlib-c/target/sdk"
```

## Python

On CPython 3.11+, install [rust-edlib from PyPI](https://pypi.org/project/rust-edlib/) with `python -m pip install rust-edlib` or `uv add rust-edlib`. To build from a checkout, run `python -m pip install ./rust-edlib-py` with Rust 1.91.1 or newer. The [Python guide](docs/python.md) covers installation, all four modes, path statistics, tied locations and short-query batches.

```python
import rust_edlib as ed

hit = ed.align("ACGTAC", b"TTACGATACGG", mode="infix")
assert (hit.score, hit.target, hit.cigar) == (1, (2, 9), "3=1D3=")
assert ed.distance_many("AC", ["AC", "TT"], max_distance=1) == [0, None]
reads = iter(["AC", b"TT"])
assert list(ed.distance_iter(reads, reference="AC", max_distance=1)) == [0, None]
query = ed.InfixQuery("AC")
assert query.endpoints("TACGAC", max_distance=0) == [(3, 0), (6, 0)]
state = ed.IncrementalGlobal(["ACGT", "ACCT"]).start()
state.extend("ACG")
assert state.distances() == [1, 2]
```

Use `bytes` or ASCII `str`. [Streams](docs/python.md#batches-and-streams) release the GIL for parallel work, bound input read-ahead by records and bytes, and report invalid records by index.

## Rust API

Pass the query first and the target second, both as byte slices (`&[u8]`). Each insertion, deletion or substitution costs one edit. Choose the function by the result you need:

| Task | Call | Result |
| --- | --- | --- |
| [Count edits](#comparing-a-read-with-a-reference) | `distance(query, target)` | Minimum edits across both full inputs |
| Score in any mode | `score(query, target, mode, cutoff, pairs)` | Minimum edits, without collecting tied ends |
| [Locate one match](#finding-a-read-in-a-longer-reference) | `locate(query, target, mode, cutoff, pairs)` | Score and one optimal target range, without traceback |
| [Get one edit path](#reading-the-edit-path) | `align_runs(query, target, mode, cutoff, pairs)` | Score, target range and coalesced edit runs, or `None` above the cutoff |
| [Find all optimal ends](#finding-all-optimal-ends) | `align(query, target, &config)` | Best score and all reported optimal ends, optionally with starts and one path |
| [Visit every end within a cutoff](#finding-a-read-in-a-longer-reference) | `InfixQuery::new(query)` | A reusable query whose `endpoints_at_most` method streams overlapping hits |
| [Search several short queries](#searching-for-several-short-reads) | `ShortInfixBatch::new(queries)` | A reusable batch for equal-length queries of 1 to 64 bytes |
| [Score a growing target](#scoring-a-growing-target) | `IncrementalGlobal::new(queries)` | Global distances to fixed queries after each extension, with cloneable branches |

`score`, `locate` and `align_runs` take the same arguments. Pass an `AlignmentMode`, an inclusive cutoff (`Some(k)` or `None` for no limit) and a slice of `EqualityPair`s. Use `&[]` for literal byte comparison. Extra pairs match in either direction but do not chain. All three calls return `Ok(None)` above the cutoff.

For literal comparisons, `prefix_distance`, `suffix_distance` and `infix_distance` have matching `*_locate` functions. To [set an inclusive edit limit](#setting-an-edit-limit) on these shortcuts or `distance`, append `_at_most` and pass `k` last.

For infix search, `align` reports only ends tied for the best score. `InfixQuery` and `ShortInfixBatch` also let you stream **every** end with a score at most `k`, even after an exact match. Use [`ShortOverhang`](#allowing-reads-to-overhang-a-target) to discount query bytes that extend past a target edge.

## Comparing a read with a reference

The read (query) `CAG` matches the first three bases of the reference (target) `CAGCAA`. A global alignment counts the remaining `CAA` as three edits. A prefix alignment leaves those bases out, so the distance is zero.

```rust
use rust_edlib::{AlignError, distance, infix_distance, prefix_distance, suffix_distance};

fn main() -> Result<(), AlignError> {
    let target = b"CAGCAA";
    assert_eq!(distance(b"CAG", target)?, 3);
    assert_eq!(prefix_distance(b"CAG", target)?, 0);
    assert_eq!(suffix_distance(b"CAA", target)?, 0);
    assert_eq!(suffix_distance(b"CAG", target)?, 1); // Closest suffix: CAA.
    assert_eq!(infix_distance(b"AGC", target)?, 0);
    Ok(())
}
```

Every mode consumes the whole query. The mode determines which part of the target counts toward the distance.

| Mode | Target span | Score only |
|---|---|---|
| `Global` (NW) | The entire target | `distance` |
| `Prefix` (SHW) | A prefix starting at byte zero | `prefix_distance` |
| `Suffix` (reverse SHW) | A suffix ending at `target.len()` | `suffix_distance` |
| `Infix` (HW) | Any contiguous substring | `infix_distance` |

The best prefix, suffix or substring can be empty. All four functions return `Result<usize, AlignError>`.

## Scoring a growing target

Use `IncrementalGlobal` when you repeatedly need distances to the same queries while building a target. Each score compares a **whole query with the entire target so far**. Extending past an exact match can raise its score again. This differs from `prefix_distance`, which reports the best prefix.

```rust
use rust_edlib::{AlignError, IncrementalGlobal};

fn main() -> Result<(), AlignError> {
    let prepared = IncrementalGlobal::new(&[b"ACGT", b"ACCT", b"ACGTA"])?;
    let mut trunk = prepared.start()?;
    trunk.extend(b"AC")?;
    let mut branch = trunk.clone();
    trunk.push(b'G')?;
    branch.push(b'C')?;
    assert_eq!(trunk.distances(), &[1, 2, 2]);
    assert_eq!(branch.distances(), &[2, 1, 3]);

    branch.clone_from(&trunk); // Reuse the branch's storage.
    branch.extend(b"TA")?;
    assert_eq!(branch.distances(), &[1, 2, 0]);
    Ok(())
}
```

Prepare once, then drop the input slices if you like. `start()` borrows the preparation. To keep it alive independently, wrap it in `Arc` and call `start_shared()`. Both share the masks across branches. An empty target starts with the query lengths. Empty collections, empty queries, duplicates and all byte values are valid. `distances()` borrows a slice in input order in constant time.

For `Q` queries, let `W` be the sum of their lengths rounded up separately to machine words (64 positions per word on 64-bit platforms). Appending a byte takes O(Q + W) time. Neither appending nor reading scores allocates. A branch stores one score per query and two words per packed position block, with no target history. Starting or cloning costs O(Q + W). The shared masks have one row per distinct query byte plus one for unseen bytes. Nearby lengths can share vector groups with limited padding.

If you need only a final score, start with `distance`: it can trim matching ends and restrict the search to a band. Incremental scoring does the work on **every** extension, including branches you later discard. See the [incremental benchmarks](tools/edlib-bench/README.md#incremental-global-scoring) for the tradeoff. The [Python](docs/python.md#scoring-a-growing-target) and [C](docs/c-api.md#scoring-a-growing-target) interfaces share the same masks and kernels and return snapshots of the scores.

## Setting an edit limit

The distance from `ACGT` to `AGGGA` is three. With a cutoff of three, `distance_at_most` returns `Ok(Some(3))`. Lower the cutoff to two and it returns `Ok(None)`. The same rule applies to prefix, suffix and infix searches.

```rust
use rust_edlib::{
    AlignError, distance_at_most, infix_distance_at_most, prefix_distance_at_most,
    suffix_distance_at_most,
};

fn main() -> Result<(), AlignError> {
    assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 3)?, Some(3));
    assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 2)?, None);

    // ATG is one edit from ACG; each mode ignores a different target flank.
    assert_eq!(prefix_distance_at_most(b"ACG", b"ATGTT", 1)?, Some(1));
    assert_eq!(prefix_distance_at_most(b"ACG", b"ATGTT", 0)?, None);

    assert_eq!(suffix_distance_at_most(b"ACG", b"TTATG", 1)?, Some(1));
    assert_eq!(suffix_distance_at_most(b"ACG", b"TTATG", 0)?, None);

    assert_eq!(infix_distance_at_most(b"ACG", b"TTATGTT", 1)?, Some(1));
    assert_eq!(infix_distance_at_most(b"ACG", b"TTATGTT", 0)?, None);
    Ok(())
}
```

If you have an estimate instead of a hard limit, use `distance_with_hint(query, target, hint)`. It returns the exact global distance even when the hint is too low. `Err(AlignError::InputTooLong)` means the dimensions or band arithmetic exceed platform limits, or a required buffer reservation failed.

## Finding a read in a longer reference

The read `ACG` is one edit from `ATG` in `TTATGTT`. To find those three bases, use `infix_locate_at_most`. The range `2..5` lets you slice the original reference directly.

```rust
fn main() -> Result<(), rust_edlib::AlignError> {
    let reference = b"TTATGTT";
    let hit = rust_edlib::infix_locate_at_most(b"ACG", reference, 1)?.unwrap();

    assert_eq!(hit.score, 1);
    assert_eq!(hit.target, 2..5);
    assert_eq!(&reference[hit.target], b"ATG");
    Ok(())
}
```

`prefix_locate`, `suffix_locate` and `infix_locate` each return one optimal half-open byte range and its score. They compare bytes literally and skip traceback. If several suffixes tie, `suffix_locate` chooses the longest. The `*_locate_at_most` variants return `Ok(None)` when the best score exceeds the cutoff.

With extra equalities, `locate` chooses the longest optimal prefix or suffix. In infix mode it selects the first end reported by `align` and the earliest optimal start for that end. It does not store the other ties. `align_runs` can choose a different optimal prefix or substring.

To score the same read against many references, prepare it once with `let prepared = InfixQuery::new(query)?;`. Each call to `prepared.distance(target)?` or `prepared.distance_at_most(target, k)?` reuses the query's equality masks and has its own scratch space. For a single reference or an exact substring search (`k = 0`), call `infix_distance` or `infix_distance_at_most` directly.

For a finite batch, `InfixQuery::for_batch(query, target_lengths, k, pairs)?` takes target lengths in bytes. It returns a prepared query if at least two targets need the same masks. Otherwise it returns `None`: score each target with `score` in infix mode, since shortcuts such as literal exact search can avoid the masks.

To visit every match within a cutoff, use `prepared.endpoints_at_most(target, k, visit)?` on a mutable prepared query. It reuses scratch space and calls `visit(end, score)` in increasing order of exclusive end, including overlaps and nonoptimal scores up to `k`. Return `ControlFlow::Continue(())` to keep searching or `ControlFlow::Break(())` to stop.

### Searching for several short reads

When all reads have the same length (1 to 64 bytes), `ShortInfixBatch` prepares them together. It owns the equality masks, so you can drop the input reads and share the batch across threads. `batch.query_len()` returns the length of each read in bytes. Use `ShortInfixBatch::with_equalities` for extra symmetric byte matches.

```rust
use rust_edlib::{AlignError, ShortInfixBatch};
use std::ops::ControlFlow;

fn main() -> Result<(), AlignError> {
    let reads = ShortInfixBatch::new(&[b"AC", b"CA"]).unwrap();
    let mut ends = [Vec::new(), Vec::new()];
    let flow = reads.endpoints_at_most(b"ACAC", 0, |index, end, score| {
        ends[index].push((end, score));
        ControlFlow::Continue(())
    })?;
    assert!(flow.is_continue());
    assert_eq!(ends[0], [(2, 0), (4, 0)]);
    assert_eq!(ends[1], [(3, 0)]);
    Ok(())
}
```

The index is the read's position in the input, even for duplicate reads. Ends increase within each read, but different reads can interleave. To search just one read without preparing it again, call `reads.query_endpoints_at_most(index, target, k, visit)?` with a two-argument `visit(end, score)` callback.

### Allowing reads to overhang a target

Use `ShortOverhang` to discount read bytes that extend past either end of a target. Prepare it once for the batch's read length. The penalty for `r` overhanging bytes is `floor(r as f32 * cost)`, rounded separately at each end. The cost must be from zero to one. `Some(max)` caps the overhang at each end; `None` allows up to the read length minus one. `Some(0)` disables overhangs.

For example, `ACGT` can match `CG` with one byte outside each end. At cost `0.5` both penalties round down to zero:

```rust
use rust_edlib::{AlignError, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow;

fn main() -> Result<(), AlignError> {
    let batch = ShortInfixBatch::new(&[b"ACGT"]).unwrap();
    let edge = ShortOverhang::new(batch.query_len(), 0.5, Some(1)).unwrap();
    let mut hits = Vec::new();
    let flow = batch.overhang_suffix_at_most(b"CG", 0, &edge, |index, end, score| {
        hits.push((index, end, score));
        ControlFlow::Continue(())
    })?;
    assert!(flow.is_continue());
    assert_eq!(hits, [(0, 3, 0)]); // Virtual end: 2 target bytes + 1 overhang.
    Ok(())
}
```

Pass the **whole target** to each method. `overhang_prefix_at_most` visits real ends from one through `min(target.len(), read_length + k)` and allows a left overhang. Use ordinary `endpoints_at_most` for later real ends, ignoring any ends already covered by the prefix. `overhang_suffix_at_most` visits only virtual ends `target.len() + r` for a positive right overhang `r`. It also allows a left overhang if the read spans both edges. Both methods skip empty targets and honor the same cutoff, ordering and early stopping rules as the batch search.

## Finding all optimal ends

The read `AC` occurs twice in `TACGAC`. `infix_distance` stops at the first exact match. Use `align` to get both ranges and an edit path for the first one.

```rust
use rust_edlib::{AlignConfig, AlignError, AlignmentMode, AlignmentTask, CigarFormat, align};

fn main() -> Result<(), AlignError> {
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Path,
        max_distance: Some(0),
        ..Default::default()
    };
    let result = align(b"AC", b"TACGAC", &config)?;

    assert_eq!(result.edit_distance(), Some(0));
    assert!(result.locations().unwrap().eq([1..3, 4..6]));
    assert_eq!(result.end_offset(1), Some(6));
    println!("{}", result.cigar(CigarFormat::Extended).unwrap()); // 2=
    Ok(())
}
```

Choose `AlignmentTask` according to what you need from `align`:

| Task | Result on a match |
|---|---|
| `Distance` | Distance and all reported optimal ends |
| `Locations` | Also the corresponding starts |
| `Path` | Also one optimal edit path for the first reported span |

`locations()` returns half-open ranges in increasing end order. For each infix end, it uses the earliest optimal start. `start_locations()` returns the starts alone. Even with `Distance`, `end_offsets()` gives the exclusive ends, here `3` and `6`. Use `end_offset(index)` for a constant-time lookup by zero-based index; an out-of-range index returns `None`. For Edlib compatibility, `end_locations()` gives inclusive ends, here `2` and `5`. An inclusive end of `-1` means offset zero.

`AlignConfig::default()` selects `Global` and `Distance` with no cutoff and no extra equalities. Set `additional_equalities` to treat pairs of bytes as equal in either order. With `max_distance: Some(k)`, `align` accepts distances up to and including `k`. If the best score exceeds `k`, the call still succeeds, but `edit_distance()` returns `None`, the ends are empty and there are no starts or path.

## Reading the edit path

The extended CIGAR `2=` describes two matching bases at `1..3`. `path()` returns one operation per alignment step for that first span. If you only want one optimal range and a path, `align_runs` groups consecutive operations of the same kind. Three matching bases become a single run of length three:

```rust
use rust_edlib::{AlignError, AlignmentMode, CigarFormat, EditOperation, Run, align_runs};

fn main() -> Result<(), AlignError> {
    let hit = align_runs(b"TAG", b"xxTAG", AlignmentMode::Suffix, Some(0), &[])?.unwrap();
    assert_eq!(hit.target, 2..5);
    assert_eq!(hit.runs, [Run { op: EditOperation::Match, len: 3 }]);
    assert_eq!(hit.cigar(CigarFormat::Extended).to_string(), "3=");
    let stats = hit.stats();
    assert_eq!(stats.matches, 3);
    assert_eq!(stats.target_coverage(5), Some(3.0 / 5.0));
    Ok(())
}
```

With the read as the query, `Insert` (`I`) consumes one read byte and `Delete` (`D`) consumes one reference byte. `Match` (`=`) and `Mismatch` (`X`) each consume one byte from both sequences. Standard CIGAR combines adjacent matches and mismatches into `M` runs.

`RunAlignment::stats()` counts operations and gap runs without expanding the path. `Alignment::stats()` returns the same counts for the first path, or `None` when no path was computed. Identity includes gap columns. For target coverage, pass the **full** target length, not just the aligned span. Ratios with a zero denominator return `None`.

## Exact global alignment on long inputs

For long, similar inputs, a literal global score can use a [narrow wavefront](docs/proofs/narrow-wavefront.md). If the strings differ in length by 1,000 bytes and the limit is 1,003, only four diagonals per layer can still reach the end within budget. A short trial may find the answer or give Myers tighter bounds. A failed prediction leaves the exact search available.

For literal byte equality, rust-edlib can try a partition or a narrow Myers corridor before running the ordinary banded search. Matches suggest where to split or where to search. They do not force the alignment through those positions. A partition must rule out cheaper placements of every piece. A corridor must rule out a better path leaving its boundaries, even if that path returns later.

An inconclusive attempt, including failure to allocate speculative storage, falls back to exact Myers. Score-only calls do not record paths. For run recovery, the 1 MiB history budget covers saved checkpoints and the active refill tile, not the input profile, working frontiers or returned runs. Custom equalities, non-global modes and `align` keep their existing semantics.

Applications that already have a global search in progress can retain a `GlobalProbe`. After considering their own partition, they can call `resume_distance(cutoff, hint)` or `resume_runs(cutoff, hint)` without trying that partition again. Both reuse the diagonal proof. Only the inclusive `cutoff` can rule out a result; an underestimated `hint` cannot. Ordinary callers can keep using `distance`, `distance_at_most`, `distance_with_hint` and `align_runs`.

## Related projects

rust-edlib is a Rust alternative to [Martin Šošić's Edlib](https://github.com/Martinsos/edlib). Both use Myers' bit-parallel algorithm to update up to 64 query positions at a time. The Rust implementation translates Edlib's banding and traceback algorithms with additional optimizations.

Edlib's NW, SHW and HW modes correspond to `Global`, `Prefix` and `Infix`. rust-edlib also offers `Suffix` and [prepared searches](#searching-for-several-short-reads). The APIs differ: `locations()` returns half-open ranges, while `end_offsets()` gives Edlib's inclusive end positions. Use upstream Edlib if you need the original `edlibAlign` C API.

Use [Bitfront](https://github.com/tmokveld/bitfront) if you need affine gap penalties, local alignment or a command-line tool for searching FASTA and FASTQ files. Bitfront can switch between wavefront search and rust-edlib during alignment. It also provides Python and C bindings.

## Benchmark results

These are median nanoseconds per call for global alignment without an edit limit. The [v0.10.1 CI run](https://github.com/tmokveld/rust-edlib/actions/runs/50042548128) compared the default Rust build (no optional SIMD features) with C++ Edlib 1.3.9 on Ubuntu 24.04 x86-64, using Rust 1.89.0 and GCC 13.3. Lower is faster.

| Query × target (bases) | Edit distance | rust-edlib score | Edlib score | rust-edlib path | Edlib path |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 500 × 500 | 1 | 50 | 11,281 | 16,840 | 36,288 |
| 1,005 × 1,000 | 7 | 12,608 | 22,548 | 32,871 | 73,116 |
| 10,005 × 10,000 | 104 | 164,095 | 338,863 | 819,059 | 2,096,250 |
| 100,023 × 100,000 | 964 | 3,788,972 | 7,424,660 | 16,474,750 | 43,832,613 |

The benchmark generates DNA with a fixed seed and a 1% chance of an edit per base. The shortest pair differs by just one edit. **Score** computes the distance alone. **Path** also reconstructs an optimal alignment. The harness checks both libraries' scores and replays the paths before timing.

To reproduce these cases, follow the [benchmark setup](https://github.com/tmokveld/rust-edlib/blob/v0.10.1/tools/edlib-bench/README.md#setup-and-quick-runs) in a `v0.10.1` checkout, then run:

```sh
sh tools/edlib-bench/run.sh 'alignment/mixed-edits-1%/global/' --sample-size 10
```

For the full panel, including bounded and infix searches, open a completed [CI run](https://github.com/tmokveld/rust-edlib/actions/workflows/ci.yml) and look for **Release benchmark** in the summary.

## Testing and correctness

rust-edlib is tested on x86-64 and ARM64 with portable, AVX2, AVX-512 and NEON builds. Differential fuzzing checks alignment scores, locations and edit paths against independent reference implementations.

See [Contributing](CONTRIBUTING.md) for build instructions, testing, fuzzing and SIMD diagnostics.

## License

[MIT](LICENSE).