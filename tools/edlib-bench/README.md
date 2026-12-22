# Edlib benchmarks

The [Criterion](https://criterion-rs.github.io/book/) suite compares the working
checkout of `rust-edlib` with upstream C++ Edlib 1.3.9 and, optionally, with a
previous `rust-edlib` revision. Run these commands from the repository root.

## Setup and quick runs

Use the repository's pinned Rust toolchain and a C++ compiler. Clone upstream Edlib once:

```sh
git clone --depth 1 --branch python-1.3.9 \
  https://github.com/Martinsos/edlib.git target/edlib-upstream
sh tools/edlib-bench/run.sh --smoke
```

Set `EDLIB_SOURCE` if your upstream checkout is elsewhere. Omit `--smoke` for
the full panel, which includes million-byte inputs. Pass a Criterion filter to
select a group (`bounded-global`, `anchored-score`, `infix-score`, or `alignment`):

```sh
sh tools/edlib-bench/run.sh anchored-score --sample-size 10
```

## Compare with a Git revision

```sh
sh tools/edlib-bench/run.sh --smoke --against 09c70ae
sh tools/edlib-bench/run.sh --against HEAD alignment --sample-size 10
```

Put `--against <ref>` before any Criterion arguments. The ref must resolve in
the local Git repository and expose the alignment and score-only APIs used by
the current suite. `09c70ae` is the pinned CI baseline; `HEAD` is useful for
comparing uncommitted changes with the current commit. The runner builds the
selected revision in a temporary directory without changing the checkout and
uses the same harness, cases, and release settings for both Rust builds.

The runner prints a Markdown table of median nanoseconds per call to stdout;
Criterion progress and confidence intervals go to stderr. With `--against`,
the table records the resolved commit and adds `Baseline ns/call` and
`Baseline / Rust`. A ratio above 1× favors the current checkout. The
[CI workflow on GitHub Actions](https://github.com/tmokveld/rust-edlib/actions/workflows/ci.yml)
publishes this table under **Release benchmark** in the run summary.

## Previous-release regressions

On pull requests and pushes to the main branches, CI also compares automatic
SIMD dispatch on Linux x86-64 and ARM64. This is separate from the historical
Criterion baseline. It selects the highest stable `vX.Y.Z` tag in the checkout's
history below the version in `Cargo.toml` and checks the tagged manifest.
To reproduce the comparison with Python 3.11+ and a full checkout with tags:

```sh
python3 tools/revisions.py target/revisions
```

Use a new output directory. Add `--smoke` for smaller fixtures. Both builds
run the same default, width, search and incremental controls on one host.
Source 1 is the release; source 2 is the working tree. The starting order
alternates across nine paired timing rounds. Peak live heap is measured
separately, without instrumentation in the timed builds.

The job summary flags increases in median time of at least 15% and 500 ns
that exceed three times the larger median absolute deviation and occur in
at least seven paired rounds. Peak heap must grow by at least 20% and 16 KiB
(16 KiB from zero). These signals don't fail CI. Missing measurements or
disagreements in the results checked by the controls do. Download the
`regressions-<runner>` artifact for the raw TSVs, build logs, CPU, compiler
and revisions.

## Native Criterion output

For native Criterion output or HTML reports without a Git comparison, invoke
Cargo directly:

```sh
EDLIB_SOURCE="$PWD/target/edlib-upstream" \
  cargo bench --locked --manifest-path tools/edlib-bench/Cargo.toml \
  --bench compare --features html_reports -- anchored-score
```

## Rust-only controls

`tools/controls.sh` builds the same consumer against one or more trusted
source directories using the pinned `rustc -O`, without Criterion or C++.
It defaults to the portable backend. With no directories it uses this checkout.
Unlike the historical CI comparison, these controls require the location,
hint and run interfaces in rust-edlib 0.6.0.

```sh
sh tools/controls.sh --smoke
# Use a fresh output directory. Freeze the baseline library without changing HEAD.
out=$(mktemp -d)
mkdir "$out/before"
git archive aadc681 src | tar -x -C "$out/before"
sh tools/controls.sh --repeat 3 "$out/before" . . > "$out/time.tsv"
sh tools/controls.sh --heap "$out/before" . > "$out/heap.tsv"
sh tools/controls.sh --counters . > "$out/work.tsv"
sh tools/controls.sh --panel profiles --heap "$out/before" . > "$out/profiles.tsv"
sh tools/controls.sh --panel shortcuts --repeat 3 "$out/before" . > "$out/shortcuts.tsv"
sh tools/controls.sh --panel budgets --counters . > "$out/budgets.tsv"
sh tools/controls.sh --panel regressions --repeat 3 "$out/before" . > "$out/regressions.tsv"
sh tools/controls.sh --panel regressions --counters . > "$out/retries.tsv"
sh tools/controls.sh --panel regressions --heap . > "$out/allocations.tsv"
sh tools/controls.sh --panel trace --heap . > "$out/trace.tsv"
sh tools/controls.sh --panel history --counters . > "$out/history.tsv"
sh tools/controls.sh --panel reuse --repeat 4 . > "$out/reuse.tsv"
sh tools/controls.sh --panel width --repeat 3 . > "$out/portable.tsv"
# Only on x86-64 with AVX-512F:
sh tools/controls.sh --panel width --native --repeat 3 . > "$out/native.tsv" 2>"$out/audit.log"
```

Source IDs are positional. Repeating a directory with the same feature set
reuses the same executable as a control. Each replicate rotates the starting
source and launches a separate process per source. Keep runs serial on an
idle machine. The runner checks
workload dimensions, realized distances, hit/miss status and result counts
across builds. The consumer validates locations and replays paths outside
timing. The checksum also captures tied choices; a change deserves inspection
but need not indicate an error.

The panels include shared versus disjoint substitution alphabets, mixed
indels, loose and vacuous cutoffs, low and high hints, 1:4 and 1:256 length
ratios in both directions, repeated queries, and separate score, single
location, all-end, all-location, unit-path and run calls. Compare `exact`
and `approx` for start recovery, and `alias-clean` with `alias-break` for
equivalent windows with and without an interruption. The `start_*` columns
in `--counters` report probes, bytes, mask words, reused starts and starts
resolved for uniform queries. A dash means the source predates those counters.
Compare `late` with `plateau` to distinguish discarded provisional ends from
ties the caller actually needs.

Use `--panel profiles` to compare anchored and general searches across word
boundaries and alphabet sizes, including irrelevant equality pairs.
`--panel shortcuts` covers embeddings, failures at either end, and mandatory
gaps with sparse and dense edits. `--panel budgets` varies the estimate and
cutoff on identical inputs, including a cutoff made vacuous by trimming.
Compare early, late and distributed misses around the sliding band with hits.
`--panel trace` spans the one-word leaf boundary and early/late bounded
failures. `--panel history` covers retries, shifted matches, checkpoint
exhaustion, a long one-substitution path and two one-edit children of a
checkpoint split. `--smoke` reduces the larger variable-size cases.

`--panel regressions` varies the DNA and edits over 12 deterministic seeds.
It covers uniform edits (1% at 100,000 bp; 0.01% and 0.1% at one million bp)
and a 65,536 bp pair with edits concentrated in the first or last quarter
(1.5% there, 0.2% elsewhere). Each row identifies the seed. Compare the
same seed across builds before summarizing ratios. The panel also includes
three planted clusters with known scores, repetitive infix misses and late
overlapping hits. `--smoke` keeps seeds 2 and 6 at full length. Use
`--counters` to inspect retries and `--heap` to check scratch space.

`--panel reuse` requires `InfixQuery`. It compares one-shot and prepared
infix scoring for 1, 8, 64 and 1,024 distinct targets per query, including
preparation and destruction once per batch. Times and allocations are per
target. Peak bytes include the prepared masks; work counts are per batch.

### Global score scheduling

Use `--panel schedule` for score-only comparisons of the same input under
different cutoffs and estimates. `--filter` selects substrings of fixture
names: `ref-` for the 67 comparison rows, `band-` for planted scores across
scheduling boundaries, `dna-` for seeded mixed edits and `trap-` for
adversarial inputs. `--smoke` limits the seeded sweep to seed 3 through
10,000 bytes. `probe` includes constructing a `GlobalProbe`; `low`, `slide`,
`accurate` and `high` use hints 0, 56, the optimum and `usize::MAX`.
See the [scheduling report](SCHEDULING.md) for the controls, results and
reproduction commands.

### Incremental global scoring

Run the same Rust-only workload with the portable library, individual native
features and automatic dispatch. Use an unused output directory. The panel
requires a revision with `IncrementalGlobal`.

```sh
out=$(mktemp -d)
set -- portable:. avx2:. avx512:. auto:.  # x86-64
# On ARM64 instead: set -- portable:. neon:. auto:.
sh tools/controls.sh --panel incremental --smoke "$@"
sh tools/controls.sh --panel incremental --repeat 4 "$@" \
  > "$out/time.tsv" 2> "$out/time.log"
sh tools/controls.sh --panel incremental --heap "$@" \
  > "$out/heap.tsv" 2> "$out/heap.log"
```

Use `--filter 2048x8` for the endpoint-frequency sweep. The deterministic
panel spans 16–10,000 query bytes and 1–128 queries, not every combination.
`similar` and `staggered` start from the same DNA, introduce mixed edits
at a requested 5%, then restore each requested length. `staggered` varies
the lengths while preserving the total query bytes. `variable` uses 0.5%
and retains length changes. There are also independent DNA sequences,
arbitrary bytes, periodic strings and interrupted repeats. `settled-K` embeds
`K` of the queries early in the target. Their distances then grow by one per
byte, while the rest stay live.

- `distance` makes a fresh global call per query at each requested endpoint.
  `scalar` is a separate, straightforward 64-bit incremental Myers control.
  `library` uses `IncrementalGlobal` in the indicated build. Each engine
  receives the same paths. The driver checks ordered scores against `distance`
  before timing and compares input, schedule and result checksums across builds.
- `linear` and `branch` include preparation, initialization, scoring and
  destruction. `reads` counts complete score vectors, not individual query
  results. A branch run advances a trunk in eight segments. Before each
  segment it takes an alternative continuation from the same prefix, using
  `clone` once and `clone_from` thereafter. `stream_B` counts both paths'
  new bytes, not their shared histories. Targets are generated outside timing.
- For `push` and `extend`, `ns_per_call` covers the entire stream starting
  from an empty state, excluding initialization. `ns_per_target_B` divides
  by `stream_B`. `logical_query_B_per_s` credits the sum of query lengths
  (`query_B`) per appended byte. This is a logical rate, not memory bandwidth.
  `distances` borrows the slice without summing or copying it.
- `--heap` reports requested heap storage, not object headers or RSS. Read
  retained bytes for `prepare` (shared masks and metadata) and `start`
  (one mutable state). `allocated_bytes_per_call` includes allocations freed
  during the call. The driver requires zero allocations for either extension,
  borrowing distances and same-sized `clone_from`. Use `--heap` separately
  from timing; `--counters` does not apply to this panel.

The single-word path advances the entire batch in input order. Longer
queries are sorted by word count, then packed in groups of up to eight
lanes (sixteen on wide x86 builds). Leading rows with zero equality and
zero vertical differences pass through the global insertion cost without
changing it. This puts every query end at the high bit of its last word.
There is no score per intermediate word, no retained target and no cutoff:
the score at an unfinished target can still fall.

On a 64-bit host with `Q` queries and `P` packed words per mask row,
`start` requests `8 × (Q + 2P)` bytes of heap. The masks use
`8 × (alphabet size + 1) × P` bytes, plus O(Q) scheduling metadata and
a fixed byte-to-row index. Preparation scans the query bytes, initializes
the mask table and, for mixed word counts, sorts in O(Q log Q) time.
Each `push` updates `P` words and `Q` scores;
`extend` amortizes the target-length check, not the column updates.
`clone_from` copies the mutable bytes even when it reuses an allocation.

#### Incremental results on native hardware

These measurements use the commands above with Rust 1.89.0, `rustc -O`,
no global CPU flags, one thread, and four process rounds with rotating
build order. Each process warms up by calibration and reports the median
of five batches. The tables use the median of rounds 2–4. The first round
is listed separately for the branching comparison; it is not a cold-cache
measurement. Heap instrumentation ran separately. All ordered results and
fixture checksums agreed.

**Update cost, ns per appended byte** (lower is better). `32 equal` is
`similar-2048x32`; `8 staggered` is `staggered-2048x8`, with query lengths
1,152–2,944 and 16,384 query bytes in total. GB/s is the automatic build's
logical query-byte rate. Columns denote feature builds, not guarantees
that a particular instruction ran on every group.

| CPU and workload | Scalar | Portable | NEON | AVX2 | AVX-512 | Auto | GB/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Apple M5 Pro, 32 equal | 1488 | 553 | 471 | — | — | 476 | 137.6 |
| AMD EPYC 9654P, 32 equal | 2828 | 825 | — | 415 | 333 | 329 | 199.3 |
| Intel Xeon Gold 6148, 32 equal | 3166 | 1497 | — | 670 | 477 | 480 | 136.4 |
| Apple M5 Pro, 8 staggered | 375 | 185 | 133 | — | — | 136 | 120.5 |
| AMD EPYC 9654P, 8 staggered | 708 | 268 | — | 148 | 252 | 148 | 111.0 |
| Intel Xeon Gold 6148, 8 staggered | 806 | 424 | — | 206 | 441 | 205 | 79.8 |

Running several independent vectors together beat a single long carry chain.
The x86 builds use AVX-512F for full eight-lane groups, or AVX2 for four
when available. Here the staggered queries fit in two groups of four.
The AVX-512-only build falls back for those groups. Allowing up to 25%
extra words per group on wide x86 reduced update time, but increased the
size of each branch. The same policy slowed the M5 Pro, which instead
limits padding to a quarter of each lane's packed height.

**Eight staggered queries, eight forks, 64 score reads.** Times in ms
include setup and both continuations (4,096 new target bytes). Brackets
give the warm range for automatic dispatch.

| CPU | Independent calls | Scalar | Portable | Auto, first round | Auto, warm median [range] | Auto vs scalar |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Apple M5 Pro | 8.716 | 1.546 | 0.766 | 0.566 | 0.576 [0.564–0.589] | 2.69× |
| AMD EPYC 9654P | 11.876 | 2.764 | 1.124 | 0.640 | 0.641 [0.639–0.643] | 4.31× |
| Intel Xeon Gold 6148 | 17.748 | 3.416 | 1.771 | 0.909 | 0.910 [0.908–0.916] | 3.75× |

With the same staggered queries and **one linear target**, independent
calls won for one final read on all three CPUs. Reading at the midpoint
and end was already enough for automatic incremental scoring to win.
That crossover is workload-specific. For `variable-4096x10`, the trunk
was only 1,024 bytes and edits were rare. Even at 16 reads with forks,
independent calls took 0.140, 0.228 and 0.771 ms respectively versus
0.651, 0.771 and 1.348 ms for automatic incremental scoring.

**Automatic build, eight staggered queries.** Preparation includes
destruction in the time panel. Heap sizes are retained bytes from the
separate allocation panel. A fresh clone allocates once; reuse allocates
nothing. Reading the scores measures obtaining the slice, not consuming it.

| CPU | Prepare (µs) | Start (ns) | Read (ns) | Clone (ns) | `clone_from` (ns) | Profile bytes | State bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Apple M5 Pro | 13.1 | 111 | 0.70 | 53 | 37 | 11,136 | 4,416 |
| AMD EPYC 9654P | 21.6 | 193 | 1.08 | 62 | 47 | 12,416 | 4,928 |
| Intel Xeon Gold 6148 | 44.6 | 266 | 1.38 | 100 | 66 | 12,416 | 4,928 |

There are costs even when updates are faster. The scalar control initialized
these states in 55, 103 and 213 ns, respectively. For a single 16-byte
query on the M5 Pro, the automatic build took 2.57 ns per byte versus
2.40 ns for portable. Both use the single-word loop. Measure the actual
distribution of query lengths, branch lengths and score reads.

The existing adjacent-word SIMD kernels were also tested on complete
64-row blocks. On EPYC they were faster than the new scalar loop for a
single long query, but need three words of mutable storage per block
instead of two, including an intermediate score. The independent-query
layout avoids that cost on every fork. It also avoids assumptions about
mask density: an isolated match can propagate through many empty words.
No final-length band or deferred target buffer is used.

#### Incremental binding overhead

To compare Rust, the installed C shared library and the installed Python
wheel, run the [matched clients](bindings/run.sh) on macOS or Linux. Use
the binding toolchain (Rust 1.91.1), a C99 compiler, CMake 3.22+, CPython
3.11+ with `venv` and `pip`, and Maturin. Linux also needs GNU `time`.
From the repository root:

```sh
out=$(mktemp -d)
python3 -m venv "$out/tools"
"$out/tools/bin/python" -m pip install maturin==1.16.0
PATH="$out/tools/bin:$PATH" RUSTUP_TOOLCHAIN=1.91.1 \
  bash tools/edlib-bench/bindings/run.sh "$out/matched"
```

The runner creates a **new** output directory. It builds all three clients
from this checkout with automatic SIMD dispatch, installs the wheel into
an isolated environment and writes the build commands to `build.log`.
`SHA256SUMS` identifies the drivers, binaries and input. The fixture uses
Python's `Random(8431)`: one 16-byte query or eight queries of 1,152–2,944
bytes, with substitutions only. This is a separate fixture from the mixed
edits in the Rust panel.

Each client prepares once. `push` and `extend` reset an existing state,
append the same 2,048 bytes one at a time or in one call, then read and
sum the scores. `branch` starts a trunk, clones it once and reuses the
clone for eight alternative 256-byte chunks. Each step scores both paths
before continuing the trunk. All 16 snapshots count toward the workload.

Before timing, the runner compares every ordered score with separate
global `distance` calls. It also checks the sums from every timed process.
Each process warms up each case once, then averages 200 repetitions for
one query or 50 for eight. The starting client rotates across seven rounds.
`summary.tsv` reports the first round and the median and range of the other
six in ns/byte or µs/branching workload. The individual TSVs contain query
count, operation, score sum and ns/workload. The matching `.log` files
record process wall time and peak RSS separately (bytes on macOS, KiB on
Linux); `order.log` records launch order.

### Native SIMD comparison

Prefix a source directory with `portable:`, `avx2:`, `avx512:`, `neon:` or
`auto:`. A plain directory means portable. `auto:` enables all three SIMD
features and leaves the choice to the target and runtime dispatch.
These are **build configurations**:
unsupported CPUs and ineligible workloads can still run portable code.
Use a source revision that implements the requested features.

The manual [Native SIMD measurements workflow](../../.github/workflows/simd.yml)
runs `width`, `simd` and `search` on x86-64 Linux and Apple Silicon. It
archives the TSVs, compiler flags, CPU information and native audit results.
The final source is the original AVX-512 build on Linux or the first NEON
build (`4f876e1`) on macOS. A CPU without AVX-512F measures fallback for
the AVX-512 build. AVX-512F alone does not establish AVX-512BW execution.

```sh
# Small selections; --filter matches a literal substring of the fixture
# name before /API on the width, simd and search panels.
sh tools/controls.sh --panel width --smoke --counters . avx2:.
sh tools/controls.sh --panel simd --filter batch- --repeat 4 . avx2:. avx512:. auto:.
sh tools/controls.sh --panel simd --filter mixed-10000-20%-s2 . avx2:.
sh tools/controls.sh --panel search --smoke --filter infix . avx2:. avx512:. auto:.
sh tools/controls.sh --panel search --filter batch/edge --heap . neon:.

# Freeze the pre-AVX2 library. The current driver builds all configurations.
out=$(mktemp -d)
mkdir "$out/original"
git archive 1aaaf51 src | tar -x -C "$out/original"

# Strict native audits, each on an x86-64 machine supporting that ISA.
# Audit builds are separate from the timed binaries.
bash tools/differential.sh current native-avx2 --audit-only
bash tools/differential.sh current native --audit-only

# Width-panel measurements with a separate global-kernel audit.
sh tools/controls.sh --panel width --native-avx2 --smoke . \
  > "$out/avx2.tsv" 2> "$out/avx2.log"
sh tools/controls.sh --panel width --native --smoke . \
  > "$out/avx512.tsv" 2> "$out/avx512.log"

# IDs: original portable, current portable, AVX2 only, AVX-512 only,
# automatic, duplicate current portable. Six rounds rotate every ID first.
set -- "$out/original" . avx2:. avx512:. auto:. .
# On ARM64 instead, run the same loop with these six sources:
# mkdir "$out/first-neon"
# git archive 4f876e1 src | tar -x -C "$out/first-neon"
# set -- "$out/original" . neon:. auto:. . "neon:$out/first-neon"
for panel in width simd search; do
  sh tools/controls.sh --panel "$panel" --repeat 6 "$@" \
    > "$out/$panel-time.tsv" 2> "$out/$panel-time.log"
  sh tools/controls.sh --panel "$panel" --heap "$@" \
    > "$out/$panel-heap.tsv" 2> "$out/$panel-heap.log"
  sh tools/controls.sh --panel "$panel" --counters "$@" \
    > "$out/$panel-work.tsv" 2> "$out/$panel-work.log"
done
```

To compare the old and new AVX-512 builds, use `avx512:"$out/original"`
and `avx512:.`. To isolate AVX2 even on an AVX-512 machine, use `avx2:.`.
The runner logs the source IDs, paths and features, `rustc -Vv`, compile
arguments, OS, architecture, CPU model where available, runtime AVX2,
AVX-512F and AVX-512BW support on x86-64, and executable SHA-256 hashes when `sha256sum`
or `shasum` is installed. Both library and driver use `--edition=2024 -O`
without global `target-cpu` or `target-feature` flags. Keep the logs and
the exact source revisions or patches with the TSVs. Use native hardware,
not emulation, translation or a cross-build, for performance claims.

`--native-avx2` and `--native` are **strict width audits** for AVX2 and
AVX-512F respectively. Each requires runtime support and observed distance,
trace and checkpoint execution with both dense and sparse profiles.
AVX2 also requires a propagated carry and both trace profiles at 96 and
97 target columns, with no AVX2 trace at 95. In `carry-custom`, the first
target byte matches only the first query bit, so the carry crosses
subsequent words with empty masks.
The separate audit executable always runs the whole width panel, even if
`--smoke` or `--filter` narrows the measured rows. Match the logged role,
dimensions, cutoff and carry mode to the case of interest; an audit pass
does not imply that every call used SIMD. No audit code runs during timing.

- `width` sweeps `k = 64 × W` at 4,097 bytes for nominal widths from one
  and two words through 3–4, 5–8, 9–16, 17–32 and up to 64. `local-W`
  uses four frequent symbols; `carry-W` uses 97 for sparse mask rows.
  Use **`mean_words` from the matching counter row** for the observed band,
  not `W`: strip rounding, edge pruning and retries can change it. `widen`
  exercises retries on one profile. Compare `k191`, `3`, `k193`, `k194`
  for the score crossover and `k2047`, `32`, `k2049` around the previous
  sparse cutoff. `strip` keeps the query at 1,024 bytes and the target just
  below, at or above 16, 32, 64 and 96 columns. `leaf` includes one- and
  two-word controls, the 24/25-word recording boundary and cutoffs 192/193.
  `custom` and `checkpoint` use 8,192 bytes and 2,048 forced edits. The
  same configured score at `wide-k4096` and `wide-k4097` keeps both cutoffs
  restrictive. `--smoke` thins the width and strip sweeps.
- `simd` requires `ShortInfixBatch`. It uses deterministic seeds 2 and 6,
  with 64, 128, 256, 512, 1,024, 4,096, 10,000, 100,000 and 1,000,000 byte
  references. It compares exact DNA, a central substitution and eight
  spread substitutions. Uniform mixed edits use 0.01% at one million,
  0.1% and 1% at 100,000, and up to 5%, 10% and 20% on shorter inputs.
  Rates describe the generator; compare the realized `d`. There are also
  clustered edits, a 1,024-byte indel in both directions, repeats, random
  bytes and divergent DNA. Compare unbounded scores to `k=d` hits and
  `k=d-1` misses, with hints, unit paths and runs on selected pairs.
  `--smoke` uses seed 2 and skips the longest inputs.
- `batch-MxB-nN-sS/scan` scans one `N`-byte target with `B` prepared
  `M`-byte queries and cutoff 2. It covers 8-, 16-, 32- and 64-byte
  queries, partial and complete groups, and duplicate indices across group
  boundaries. Each query has an exact hit. `queries` counts real inputs,
  `spans` counts callbacks. Timing includes the callback but excludes
  preparation. `batch-32x16-n128-s2` and `-s6` stagger the hits across a
  short target. Compare with the second visitor in `search` below.
- `stop-MxB-nN/break` has only one matching query, the last. The million-byte
  targets check cancellation within the first group. Shorter targets also
  place the matching query beyond a full group, so previous groups must
  complete their scans. Report time to break, not throughput.
- `search` runs the same prepared searches on either architecture, using
  the ARM panel's columns and seeds 2 and 6. It accepts the same explicit
  source list as `simd`, without appending any builds. `infix` includes
  one-shot and prepared scores, a divergent input, and bounded and endpoint
  scans with dense and sparse masks, partial words and unknown symbols.
  Endpoint timings reuse scratch; heap counts include its first allocation.
  `batch/edge` measures prefix and suffix overhangs with fractional penalties.
  `batch/custom` includes setup for 128 queries of width 16 with additional
  equalities. `batch/staggered` repeats the short 16-query workload with a
  different callback. Other batches cover misses, sparse hits, dense
  duplicates and early cancellation. Keep `seed`, `m`, `n`, `queries` and
  `k` with the case name when comparing rows.

The `width`, `simd` and `search` panels report the inclusive cutoff in `k`.
`0` requests an exact match. `-` means that the call takes no cutoff, including
setup, unbounded scores and calls with a hint rather than a limit.

For both batch panels the driver separately checks **every query's ordered
`(end, score)` sequence** against single scans outside measurement. Overhangs
use a singleton batch and the same penalties. The inexpensive timing checksum
allows interleaving across queries; it is not the correctness check.

### Reading the measurements

- **Time** reports the median of five calibrated batches in ns/call, including
  result destruction. No heap or work instrumentation is compiled in.
- **Heap** uses a counting system allocator in the driver only. Allocations
  (including reallocations) and retained bytes are per call. Peak is the
  largest additional live allocation total across individual calls. Fixtures
  and validation are excluded. These are requested bytes, not RSS.
- **Counters** compiles both sides with `--cfg edlib_counters` and skips
  sources without the hooks. Counts are totals over the target set. Attempts
  are Myers passes, not shortcut hits. Word and column updates include
  projection samples and checkpoint tile refills, including unsuccessful
  refill attempts. For `1aaaf51` and `4f876e1` the runner restores the
  missing column count at the refill site in a temporary counters-only copy.
  It logs this adjustment and leaves timing, heap and source trees unchanged.
  Do not add all `recomputed_columns` to historical totals: other reconstruction
  passes already counted their columns. A dash in a counter column means the
  source lacks that hook.
  - `forward_columns` and `forward_words` include scoring, samples and passes
    that score and record a trace together. `reverse_columns` and `reverse_words`
    measure infix start recovery. `recomputed_columns` and `replay_words`
    measure recovery after the score is known. These three pairs sum to
    `columns` and `words`. `splits`, `split_columns` and `split_words` isolate
    fresh Hirschberg splits within replay, not certified cuts or logical ties.
  - `trace_bytes` counts trace payload written. `checkpoint_writes` and
    `checkpoint_write_bytes` count saved bands and their block payload, even
    on retries or when no sweep follows. `checkpoints` and `checkpoint_bytes`
    count bands and bytes read. Before separate write counters, these last two
    counted reads for cuts but writes for tiles.
  - `direct_tracebacks` counts one-edit recoveries, including children.
    `direct_bytes` counts aligned byte positions inspected by these scans,
    not physical memory traffic.

  Where available, `passes` lists scheduled bounds and word counts in
  order: `64-2590,321+20579`
  means a miss at 64 after 2,590 word updates, then a hit at 321 after 20,579.
  This list excludes sampling and work outside the pass scheduler, so it
  need not sum to the totals. `mean_words` is total `words / columns` or
  `-` when no columns ran. For a short batch this measures lane work per
  group column, not a global band. Never time these builds.

For each case and seed, report the first process separately, then take
the median and range of `ns_per_call` across the remaining processes.
Throughput is `1e9 / ns_per_call` alignments/s (multiply by
`queries` for a batch scan). Divide the median for ID 1 or 2 by the candidate
median for speedup versus the original or current portable implementation.
Compare ID 2 with the identical portable executable (ID 6 on x86-64, ID 5
on ARM64 in the source lists above) before interpreting a ratio.
Report the build configuration and observed ISA separately. Include the
realized distance, cutoff, `mean_words` and retry schedule from the matching
counter row. For batch scans, report the query count, target length, callbacks
and ns/scan as well as alignments/s; padding is work, not extra alignments.

Summarize the timing matrices with the source order shown above:

```sh
python3 tools/simd-summary.py "$out/width-time.tsv" > "$out/width-summary.tsv"
python3 tools/simd-summary.py "$out/simd-time.tsv" > "$out/simd-summary.tsv"
python3 tools/simd-summary.py "$out/search-time.tsv" > "$out/search-summary.tsv"
```

## Native ARM64 controls

`--panel neon` keeps the ARM-specific global workload list and includes all
`search` cases. For identical cross-CPU inputs use `width`, `simd` and
`search` with explicit source lists as shown above.

Use a native `aarch64` Rust toolchain on Apple Silicon or ARM64 Linux, not
Rosetta, QEMU or a cross compiler. Run the audit below separately. Freeze
the pre-NEON Rust sources and use the **same current consumer** for each
library. The panel appends current portable and current NEON automatically;
the extra `.` gives two identical portable controls.

```sh
out=$(mktemp -d)
mkdir "$out/before"
git archive 1aaaf511 src | tar -x -C "$out/before"
bash tools/differential.sh current neon-native
sh tools/controls.sh --panel neon --repeat 4 "$out/before" . > "$out/time.tsv"
sh tools/controls.sh --panel neon --heap "$out/before" > "$out/heap.tsv"
sh tools/controls.sh --panel neon --counters "$out/before" > "$out/work.tsv"
```

Each distinct source and feature set gets a `rustc --edition=2024 -O` build.
The duplicate portable control runs the same binary in another process.
Never combine allocation tracking, work counters or `neon-audit` with
timings. `--smoke` selects a short panel. The full panel uses seeds 2 and 6,
rotates source order across processes, and checks results against the first
source.
Each complete search consumes its score, path or endpoint stream; the
checksum includes the original query index, end and score, independent
of cross-query interleaving. `setup` times construction and destruction,
not a scan. `break` measures time to stop at the first report.

For a completed call taking `t` seconds on `q` queries of `m` bytes against
one `n`-byte target, ns/alignment is `1e9*t/q`, alignments/s is `q/t`,
target B/s is `n/t` (one shared target), lane-target B/s is `q*n/t`, and
logical byte pairs/s is `q*m*n/t`. These last three are **input** rates,
not memory bandwidth or executed DP cells. Setup and early breaks do not
receive credit for scanning a target. For batch work counters, columns
count group iterations and words count updated lanes including padding.
For global work, words are active 64-bit blocks, not SIMD instructions.

Compare like case, seed, dimensions, cutoff and replicate. Keep the two
portable controls to estimate variation; repeat on an otherwise idle host.
Record `rustc -vV`, CPU, OS, load and power mode. On macOS also check
`pmset -g therm`; a change in core class, clock or thermal state can easily
swamp a small difference.

## Portable and native agreement

```sh
bash tools/differential.sh                      # portable vs avx512; fallback allowed
bash tools/differential.sh current avx2         # portable vs avx2; fallback allowed
bash tools/differential.sh avx2 avx512          # compare independent single-ISA builds
bash tools/differential.sh current both         # portable vs automatic dispatch
bash tools/differential.sh current native-avx2  # require AVX2, even on AVX-512 CPUs
bash tools/differential.sh current native       # require AVX-512F
bash tools/differential.sh current neon         # portable vs neon; fallback allowed
bash tools/differential.sh current neon-native  # require native ARM64 execution
bash tools/differential.sh /path/to/pristine-v0.5.1 default
```

Append `--audit-only` to `current native-avx2`, `current native` or
`current neon-native` to run the native checks without the full differential
corpus. Audit messages come from the kernels, not from feature detection.
Do not use audit builds for timing.

`native-avx2` and `native` enable `avx2-audit` and `avx512-audit` respectively
in isolation. They require runtime support, observed updates for distance,
checkpoint and trace passes with custom equalities and both carry modes,
multiword infix updates, ordinary batches, both overhang directions and
incremental global updates checked against a scalar prefix oracle.
Check the emitted ISA and lane count: AVX-512 byte and halfword kernels
require BW, with wider lanes available on F-only hardware. The batch tests
count columns to catch scans that do too much work before a callback break.
The AVX2 audit also checks that a carry actually propagated through a word.

`neon-native` requires a native NEON build and actual updates for distance,
trace, checkpoint, split and infix, plus all four lane widths for ordinary
batches and both overhang directions. It also checks portable fallback for
singletons and narrow bands. A `sparse=true` suffix identifies actual sparse
updates separately from the dense specialization.

For incremental scoring, the native checks require at least two words
per query group at each eligible group size: 2, 4 and 8 lanes for NEON,
4, 8 and 16 for AVX2, and 8 and 16 for AVX-512F. The search fuzz replay
also requires an eight-lane, two-word update on `seed-incremental-fork`
itself. Short queries, empty groups and other seeds cannot satisfy it.

Current-source comparisons also compare batch infix, prefix and suffix
callback streams per query. The legacy library has no batch API. `current both`
checks a changing infix band against scalar DP and requires observed updates
at eight and sixteen live words when AVX2 and AVX-512F are available.

The release and Python publication workflows require the native AVX-512
audit at the release commit, including BW for both compact lane widths.
Set the repository variable `AVX512_RUNNER` to a trusted Linux x86-64
runner label with AVX-512F and BW. The default is `ubuntu-24.04`; a host
without either feature fails the release check. The audit log is attached
to the workflow run with the source SHA.

The full comparison checks scores, ordered endpoints and starts, and independently
replays paths. Legacy leaf and one-byte split fixtures require exact unit
operations. Other optimal unit-path differences are reported separately,
including the 2,048 versus 2,049 repeated-byte tie. Coalesced runs need not
match the unit path.
