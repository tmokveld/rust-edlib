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

Source IDs are positional. Repeating a directory gives an identical-source
control. Each replicate rotates the starting source and launches a separate
process per source. Keep runs serial on an idle machine. The runner checks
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

`--panel width` varies the nominal band at a fixed query length, with both
local and propagating carries. Compare `words / columns` in `--counters`
runs for actual mean update widths. The `widen` cases exercise multiple
passes on one profile. `--native` is restricted to this panel. It first
runs a separate audit build and requires observed AVX-512F score and trace
execution for both carry cases. Individual passes can still be portable:
inspect the audit log before attributing results to SIMD. The timing build
has no audit logging.

- **Time** reports the median of five calibrated batches in ns/call, including
  result destruction. No heap or work instrumentation is compiled in.
- **Heap** uses a counting system allocator in the driver only. Allocations
  (including reallocations) and retained bytes are per call. Peak is the
  largest additional live allocation total across individual calls. Fixtures
  and validation are excluded. These are requested bytes, not RSS.
- **Counters** compiles both sides with `--cfg edlib_counters` and skips
  sources without the hooks. Counts are totals over the target set. Attempts
  are Myers passes, not shortcut hits. Word and column updates include
  projection samples. Trace bytes count payload written; checkpoint bytes
  count saved blocks retained for the reverse sweep. Recomputed columns are
  reconstruction passes over a known-score span. Where available, `passes`
  lists scheduled bounds and word counts in order: `64-2590,321+20579`
  means a miss at 64 after 2,590 word updates, then a hit at 321 after 20,579.
  This list excludes sampling and work outside the pass scheduler, so it
  need not sum to the totals. Never time these builds.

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

These are independent `rustc --edition=2024 -O` builds. Never combine
allocation tracking, work counters or `neon-audit` with timings. `--smoke`
selects a short panel. The full panel uses seeds 2 and 6, rotates source
order across processes, and checks results against the first source.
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
bash tools/differential.sh                 # current portable vs avx512; fallback allowed
bash tools/differential.sh current native  # require real AVX-512F execution
bash tools/differential.sh current neon    # feature comparison, fallback allowed
bash tools/differential.sh current neon-native  # require native ARM64 execution
bash tools/differential.sh /path/to/pristine-v0.5.1 default
```

`native` requires AVX-512F runtime support and observed SIMD updates for
distance, checkpoint and trace passes, including custom equalities.
`neon-native` requires a native NEON build and actual updates for distance,
trace, checkpoint, split and infix, plus all four lane widths for ordinary
batches and both overhang directions. It also rejects unexpected NEON
execution on singleton, sparse-profile and narrow-band controls. Audit
messages come from the kernels, not from feature detection.

The comparison checks scores, ordered endpoints and starts, and independently
replays paths. Legacy leaf and one-byte split fixtures require exact unit
operations. Other optimal unit-path differences are reported separately,
including the 2,048 versus 2,049 repeated-byte tie. Coalesced runs need not
match the unit path.
