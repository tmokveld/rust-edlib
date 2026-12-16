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
and `approx` for start recovery. Compare `late` with `plateau` to distinguish
discarded provisional ends from ties the caller actually needs.

Use `--panel profiles` to compare anchored and general searches across word
boundaries and alphabet sizes, including irrelevant equality pairs.
`--panel shortcuts` covers embeddings, failures at either end, and mandatory
gaps with sparse and dense edits. `--panel budgets` varies the estimate and
cutoff on identical inputs, including a cutoff made vacuous by trimming.
Compare early, late and distributed misses around the sliding band with hits.
`--panel trace` spans the one-word leaf boundary and early/late bounded
failures. `--panel history` covers retries, shifted matches, and checkpoint
exhaustion. `--smoke` reduces the larger variable-size cases.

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

### Native SIMD comparison

Prefix a source directory with `portable:`, `avx2:`, `avx512:` or `auto:`.
A plain directory means portable. `auto:` enables both features and leaves
the choice to runtime dispatch. These are **build configurations**:
unsupported CPUs and ineligible workloads can still run portable code.
Use a source revision that implements the requested features.

The manual [Native SIMD measurements workflow](../../.github/workflows/simd.yml)
archives both panels, compiler flags, CPU information and native audit results.
It also includes the original AVX-512 build as a seventh control. A runner
without AVX-512F measures fallback for that ID, not AVX-512 performance.

```sh
# Small selections; --filter matches a literal substring of the fixture
# name before /API on the width and simd panels.
sh tools/controls.sh --panel width --smoke --counters . avx2:.
sh tools/controls.sh --panel simd --filter batch- --repeat 4 . avx2:. avx512:. auto:.
sh tools/controls.sh --panel simd --filter mixed-10000-20%-s2 . avx2:.

# Freeze the pre-AVX2 library. The current driver builds all configurations.
out=$(mktemp -d)
mkdir "$out/original"
git archive 1aaaf51 src | tar -x -C "$out/original"

# Strict native audits, each on an x86-64 machine supporting that ISA.
# Include both batch word widths and the scalar suffix oracle.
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
for panel in width simd; do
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
arguments, OS, architecture, CPU model where available, runtime AVX2 and
AVX-512F support on x86-64, and executable SHA-256 hashes when `sha256sum`
or `shasum` is installed. Both library and driver use `--edition=2024 -O`
without global `target-cpu` or `target-feature` flags. Keep the logs and
the exact source revisions or patches with the TSVs. Use native x86-64,
not emulation, translation or a cross-build, for performance claims.

`--native-avx2` and `--native` are **strict width audits** for AVX2 and
AVX-512F respectively. Each requires runtime support and observed distance,
trace and checkpoint execution with both dense and sparse profiles.
AVX2 also requires the kernel to report an actual propagated carry. In
`carry-custom`, the first target byte matches only the first query bit,
so the carry crosses subsequent words with empty masks.
The separate audit executable always runs the whole width panel, even if
`--smoke` or `--filter` narrows the measured rows. Match the logged role,
dimensions, cutoff and carry mode to the case of interest; an audit pass
does not imply that every call used SIMD. No audit code runs during timing.

- `width` sweeps `k = 64 × W` at 4,097 bytes for nominal widths from one
  and two words through 3–4, 5–8, 9–16, 17–32 and up to 64. `local-W`
  uses four frequent symbols; `carry-W` uses 97 for sparse mask rows.
  Use **`mean_words` from the matching counter row** for the observed band,
  not `W`: strip rounding, edge pruning and retries can change it. `widen`
  exercises retries on one profile. `strip` keeps the query at 1,024 bytes
  and the target just below, at or above 16, 32 and 64 columns. `leaf`
  includes one- and two-word controls and full trace recording; `custom`
  and `checkpoint` use 8,192 bytes and 2,048 forced edits. `--smoke` thins
  the width and strip sweeps.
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
  `M`-byte queries and cutoff 2. It covers 32- and 64-bit words, partial
  and complete groups, and duplicate indices across group boundaries.
  Each query has an exact hit. The driver compares hit counts and an
  order-independent checksum with single-query scans. `spans` counts
  callbacks. Timing includes the callback but excludes batch construction.
  AVX2 advances both occupied halves of a group together at each target
  byte and skips an empty second half. Count one scan per group, not one
  per vector.
- `stop-MxB-n1000000/break` stops on the first exact hit in the second
  half-row. Only that query matches. A one-byte query must not wait for the
  first half to scan a million bytes. Report time to break, not throughput.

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
  refill attempts. Trace bytes count payload written; checkpoint bytes
  count saved blocks retained for the reverse sweep. Recomputed columns are
  reconstruction passes over a known-score span. Where available, `passes`
  lists scheduled bounds and word counts in order: `64-2590,321+20579`
  means a miss at 64 after 2,590 word updates, then a hit at 321 after 20,579.
  This list excludes sampling and work outside the pass scheduler, so it
  need not sum to the totals. `mean_words` is total `words / columns` or
  `-` when no columns ran. For a short batch this measures lane work per
  group column, not a global band. Never time these builds.

For each case and seed, report the first process separately, then take
the median and range of `ns_per_call` across the remaining processes.
Throughput is `1e9 / ns_per_call` alignments/s (multiply by
`B` for a batch scan). Divide the median for ID 1 or 2 by the candidate
median for speedup versus the original or current portable implementation.
Compare IDs 2 and 6 to gauge run-to-run noise before interpreting a ratio.
Report the build configuration and observed ISA separately. Include the
realized distance, cutoff, `mean_words` and retry schedule from the matching
counter row. For batch scans, report the query count, target length, callbacks
and ns/scan as well as alignments/s; padding is work, not extra alignments.

Summarize the two timing matrices with the source order shown above:

```sh
python3 tools/simd-summary.py "$out/width-time.tsv" > "$out/width-summary.tsv"
python3 tools/simd-summary.py "$out/simd-time.tsv" > "$out/simd-summary.tsv"
```

## Native ARM64 controls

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
and batch scans using both 32-bit and 64-bit lanes. The batch tests count
columns to catch scans that do too much work before stopping at a callback
break. The AVX2 audit also checks that a carry actually propagated through a
word.

`neon-native` requires a native NEON build and actual updates for distance,
trace, checkpoint, split and infix, plus all four lane widths for ordinary
batches and both overhang directions. It also rejects unexpected NEON
execution on singleton, sparse-profile and narrow-band controls.

The full comparison checks scores, ordered endpoints and starts, and independently
replays paths. Legacy leaf and one-byte split fixtures require exact unit
operations. Other optimal unit-path differences are reported separately,
including the 2,048 versus 2,049 repeated-byte tie. Coalesced runs need not
match the unit path.
