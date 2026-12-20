# Measuring global scores

[Global specification](README.md) · [Existing benchmark tools](../../tools/edlib-bench/README.md)

The question for the complete solver is whether a shortcut saves
enough work on the calls it settles to pay for its unsuccessful
attempts elsewhere. For example, a failed wavefront can reduce a
later search's price range while adding its own time and storage.
The measurements here include both costs.

## What was timed

Each request calls [`distance` or `distance_at_most`](../../src/lib.rs)
on two byte slices with literal equality and fixed global endpoints.
Timing covers all dispatch, trimming, allocation, retries and cleanup.
Every invocation starts without a retained workspace. Generation,
reference scores, process startup and formatting are outside the
timer. A repeated batch can still benefit from warm CPU caches.
These measurements say little about traceback or callers that
maintain their own search state.

Release binaries were built separately for each revision and feature
set on native x86-64 Linux in GitHub Actions using Rust 1.91.1, thin
LTO and one codegen unit. The portable build requests no optional
vector backends. The SIMD build enables `avx2,avx512,neon` and
retains runtime detection. The single-feature builds enable only
the indicated x86 backend. The compiler can still vectorize ordinary
Rust in every build.

Within one job both sides used the same requests and the same host.
A calibration doubles the calls per batch until the batch takes at
least 500 μs or reaches 65,536 calls. Each per-call time is the median
of seven batches divided by the call count. The comparison below uses
two rounds with reversed execution order, taking the median of those
per-call times. The smaller comparisons in the individual notes use
two or three rounds.

A ratio is the later time divided by the earlier time. **Below one
is faster.** Counts compare the times strictly. Median, P95 (nearest
rank) and worst refer to individual ratios. Sum divides the sum of
the later per-call times by the corresponding earlier sum. It gives
each request one execution. One expensive request can outweigh
hundreds of small improvements. Tiny differences can reflect noise
or compiler layout, even when dispatch counts are unchanged.

## Inputs

Let `d` be the exact global distance. A single pair may appear at several
cutoffs, each counted as one request.

- The original 448 requests comprise 77 fixed, 159 long, 116 challenge
  and 96 stress requests. Each pair is tested without a cutoff, one below
  the optimum when possible, at the optimum and with extra slack.
  Some also use small fixed cutoffs. The challenge requests are
  included in the original 448.
- The structural panel uses 12 pairs in four regimes, with 193 to
  4,096 inserted bytes in one to eight runs. The insertions use the
  input alphabet. Some calls swap query and target.
- An independent panel uses 54 other pairs with changes at the ends,
  in the interior, distributed throughout, structural or mixed. Each
  pair runs without a cutoff, at `d−1`, at `d`, and with extra slack.
- The [skew panel](literal-certificates.md#measurements-of-very-unequal-lengths)
  has 1,190 requests with long-to-short ratios of 2, 4 or 16.
  The [split and extension panels](narrow-wavefront.md#measurements-of-displaced-searches)
  use 504 and 576 requests respectively to stress failed placements
  and expensive matching runs. They are development controls. Their
  concentrated input distributions need not resemble an application's
  workload.
- A further 208 requests combine 48 cases with shifted matching regions
  and 160 cases where a forced first change precedes distributed or
  clustered changes on a periodic background.

## Combined public scores

These measurements compare `06b79ae5` with 0.12.0 (`dc5d2e9b`). The
portable and SIMD jobs ran on EPYC 9V45 and EPYC 9V74,
respectively. Compare revisions within a build. These jobs
do not isolate the effect of an instruction set.

| Requests and build | Faster / slower / tied | Median | Sum | P95 | Worst |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original, portable | 327 / 121 / 0 | 0.8737 | 0.3881 | 1.031 | 1.449 |
| Original, SIMD | 303 / 143 / 2 | 0.9056 | 0.3980 | 1.060 | 1.196 |
| Challenge, portable | 70 / 46 / 0 | 0.9948 | 0.2213 | 1.035 | 1.375 |
| Challenge, SIMD | 43 / 73 / 0 | 1.0037 | 0.3437 | 1.049 | 1.196 |
| Structural, portable | 38 / 10 / 0 | 0.1187 | 0.2415 | 1.023 | 1.032 |
| Structural, SIMD | 38 / 10 / 0 | 0.2585 | 0.3074 | 1.024 | 1.039 |
| Independent, portable | 142 / 74 / 0 | 0.1481 | 0.2381 | 1.054 | 1.159 |
| Independent, SIMD | 139 / 77 / 0 | 0.2523 | 0.2911 | 1.067 | 1.226 |
| Skew, portable | 848 / 342 / 0 | 0.2251 | 0.2225 | 1.224 | 1.542 |
| Skew, SIMD | 860 / 330 / 0 | 0.2772 | 0.2336 | 1.264 | 1.631 |
| Split, portable | 307 / 197 / 0 | 0.6484 | 0.3979 | 1.474 | 3.446 |
| Split, SIMD | 233 / 271 / 0 | 1.0052 | 0.4517 | 1.563 | 3.470 |
| Extension, portable | 430 / 146 / 0 | 0.4801 | 0.3677 | 1.068 | 1.229 |
| Extension, SIMD | 321 / 255 / 0 | 0.9346 | 0.5215 | 1.123 | 1.301 |
| Shifted and periodic, portable | 196 / 12 / 0 | 0.0015 | 0.1379 | 1.009 | 1.203 |
| Shifted and periodic, SIMD | 197 / 11 / 0 | 0.0025 | 0.1386 | 1.011 | 1.490 |

On the original 448 calls the SIMD sum changed from 1362.6 to 542.3 ms.
Counting both inputs, that is 163.5 decimal MB/s after the change.
The largest single increase on that panel was 374.6 μs.

### Runtime dispatch

Time columns below are ratios of sums. The final columns count requests
entering each backend on the original and structural panels combined
(496 requests). A call can use both backends or finish before either.

| Build | Host | Original | Structural | Independent | AVX2 calls | AVX-512F calls |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Portable | EPYC 9V45 | 0.3881 | 0.2415 | 0.2381 | 0 → 0 | 0 → 0 |
| SIMD | EPYC 9V74 | 0.3980 | 0.3074 | 0.2911 | 162 → 80 | 221 → 98 |
| AVX2 | EPYC 7763 | 0.4780 | 0.2886 | 0.2871 | 303 → 138 | 0 → 0 |
| AVX-512 build, portable fallback | EPYC 7763 | 0.3864 | 0.2460 | 0.2397 | 0 → 0 | 0 → 0 |
| AVX-512 build, active AVX-512F | EPYC 9V45 | 0.3756 | 0.2962 | 0.2639 | 0 → 0 | 328 → 149 |

The EPYC 7763 did not expose AVX-512F. Its AVX-512-only build used
the portable backend. The combined build on the EPYC 9V74 exercised
both x86 backends. A separate 9V74 runner did not expose AVX-512F.
These counts come from the kernels that executed on each host.

The active AVX-512F repeat measured 288 wins and 160 losses on the
original requests, with a median ratio of 0.856, P95 of 1.078 and a
maximum of 1.200. On the challenges 71 of 116 requests slowed down,
although the summed time fell to 0.3305 of the original. On the split
panel the largest slowdown was 3.152 at lengths 4,096 and 4,336.

Two further jobs each compared all four feature sets on the same
EPYC 7763 runner within the job. The portable summed ratios on the
original panel were 0.3855 and 0.3847. With all features enabled
they were 0.4811 and 0.4809. The latter builds used AVX2 on 138 of
496 requests, down from 303. Comparing the two new builds directly,
the combined build took 0.9332 and 0.9366 of the portable time,
although its median ratios were 1.002 and 1.003.

The portable build made 325 wavefront trials, including retries.
The scheduler returned 89 exact scores and 28 misses from these trials,
and 138 calls continued with bounds. With SIMD enabled those counts
were 321 trials, 88 scores, 27 misses and 138 continuing calls.

The timers in the counter build attributed 3.40 ms portable and
5.28 ms SIMD to inconclusive trials below the current ceiling. These
figures include counter overhead and cannot be subtracted from the
public timings. A trial can still leave a useful bound.

### Apple Silicon

A separate local run used the same two-round protocol on an Apple
M5 Pro running macOS 26.6.2 with Rust 1.91.1. These measurements
are native arm64. The NEON builds entered a NEON kernel for 121
of the 496 controls before the changes and 61 after them.

| Build against its 0.12.0 counterpart | Faster / slower / tied, original | Median | P95 | Worst | Original sum | Structural sum | Independent sum |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Portable | 324 / 120 / 4 | 0.8081 | 1.030 | 1.115 | 0.4102 | 0.2552 | 0.2546 |
| NEON | 341 / 105 / 2 | 0.8414 | 1.019 | 1.123 | 0.4342 | 0.2812 | 0.2658 |

On the later revision the NEON build took 0.9465 of the portable
time on the original requests and 0.8223 on the structural panel.
The original requests split evenly at 223 wins, 223 losses and two
ties. Workloads that finish on the frontier may do no vector work.
The [separate native feature workflow](https://github.com/tmokveld/rust-edlib/actions/runs/50615437625)
also tested the NEON path on macOS and both x86 backends on Linux.

### Working storage

Separate builds count dispatch and heap activity. A call allocating
at least once counts once. Peaks measure additional simultaneously
live requested heap bytes, excluding inputs, stack storage, allocator
metadata and process overhead. The final column gives the largest
increase for any individual request, even when the panel peak fell.

| Panel and build | Calls allocating | Peak bytes | Largest increase |
| --- | ---: | ---: | ---: |
| Original, portable | 298 → 221 | 8,356,600 → 8,356,600 | 318,984 |
| Original, SIMD | 298 → 221 | 8,155,424 → 8,356,600 | 318,984 |
| Structural, portable | 48 → 12 | 2,129,920 → 1,064,960 | 0 |
| Structural, SIMD | 48 → 14 | 2,129,920 → 1,064,960 | 0 |
| Independent, portable | 202 → 102 | 5,844,800 → 1,486,560 | 0 |
| Independent, SIMD | 202 → 102 | 5,844,800 → 1,453,920 | 0 |
| Skew, portable | 985 → 171 | 264,192 → 263,168 | 0 |
| Skew, SIMD | 985 → 171 | 264,192 → 263,168 | 0 |

Fewer calls allocating can still mean more allocations overall. On
the original panel, counting every allocation and reallocation,
the portable total changed from 1,688 to 1,496 and the SIMD total
from 1,138 to 1,232.

### Where speculation costs time

On 814 skew requests the scan for one or two extra edits returned
a score or proved a miss. All 814 improved on both builds without heap
allocation. Their summed ratios were 0.0345 portable and 0.0446 SIMD.
On 171 others the scan failed to decide the answer. The subsequent
Myers word counts were unchanged. Only eight improved on the portable
build and none on SIMD. The summed ratios rose to
1.0263 portable and 1.0381 SIMD. The worst ratios among these
failures were 1.542 and 1.631. A linear scan is a measurable cost
even when its storage is constant.

The largest relative slowdowns on the split and extension panels for
each build are shown below. Times include any fallback.
The reach count excludes work in other solvers.

| Build | Lengths | Regime | Distance | Before μs | After μs | Reaches |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| Portable | 4,096 / 4,336 | Tight miss | 432 | 66.7 | 229.8 | 66,711 |
| SIMD | 4,096 / 4,336 | Tight hit | 433 | 42.1 | 146.2 | 38,921 |

A second trial can cost more than the band it replaces. In these
panels the number of requests taking more than 1.5 times the original
time was 24 portable and 27 SIMD. All came from the split panel and
made two trials. The SIMD tight hit above also required all 20,976
Myers word updates of the earlier solver.

A less frequent failure can still cost more in absolute time. The 48
shifted controls alone had summed ratios of 0.3892 portable and 0.4822
SIMD. A binary pair of lengths 65,536 and 73,728 at cutoff 8,470
required 732,327 reaches before returning to Myers. It added 1.93 ms
in the SIMD build. The other 160 periodic controls improved on both
builds, often because the forced first edit allowed a simple
[literal certificate](literal-certificates.md).

## Loose cutoffs on Apple silicon

A local comparison on an Apple M5 Pro used Rust 1.91.1 and two rounds
in opposite orders. It compared the [prior scheduler](https://github.com/tmokveld/rust-edlib/commit/06b79ae5f90227f4ce43e5f877a1cadc49c2e459)
with the [capped forecast](https://github.com/tmokveld/rust-edlib/commit/efdc062b97208d39951a1936c6cba67304b6f382).
Each time is the median of the two seven-batch medians. The first
row uses portable rust-edlib. The second calls the same Bitfront
revision with all runtime backends enabled and only rust-edlib changed.

| 480 bounded calls | Wins / losses / ties | Median ratio | Ratio of sums | P95 | Worst |
| --- | ---: | ---: | ---: | ---: | ---: |
| Portable | 271 / 208 / 1 | 0.999 | 0.776 | 1.070 | 1.245 |
| Via Bitfront | 228 / 250 / 2 | 1.000 | 0.776 | 1.083 | 1.302 |

Lengths, displacements, symbol frequencies and edit positions vary.
In each build 98 calls made another trial. It found 48 optima and
handed 50 calls back to the complete solver. Late clusters and dense
tails increased the portable time sums by 2.4% and 3.8%. The worst
case on both builds was a miss at lengths 16,387 and 16,899. The
benefit came mainly from distributed errors and scores at the stack
limit. The policy trades additional work on a failed forecast for
less work on a wide band.

On a separate holdout of lengths 45,270 and 44,677 with distance 743
and limit 6,327, the portable call fell from 4.396 ms to 149 µs. The
delegated call fell from 3.882 ms to 148 µs. Both went from four heap
requests with a peak of 1,486,560 live bytes to zero. The trial still
uses stack storage. These results do not measure the x86 strip
comparison. In particular the 2,945 cutoff in the
[earlier experiment](narrow-wavefront.md) is below the fourfold
threshold of 3,840 and remains outside this change.

## Checking the answers

Separate correctness runs compared against scalar dynamic programming
and independently priced scripts. They also replayed returned paths,
tested all four endpoint modes and included literal conflicts,
non-transitive equality pairs and repeated calls with hints. On each
tested build the literal suite covered 22,512 pairs and 177,984 exact
or bounded observations, including 6,016 very unequal pairs. The
general and stress runs added 26,709 and 5,202 score observations.
Twelve large pairs added 36 checks, including two where an optimal
single-gap placement costs more than the true optimum. The same
input can occur at several cutoffs. The recorded digests of 59,934
replayed alignments agreed with 0.12.0 in each corresponding build.
This comparison keeps the backend fixed because different kernels
can choose different optimal scripts.

One way to construct a large control without a costly reference matrix
is to draw 16,384 query bytes from a binary alphabet. Copy the query
into the target. Replace its first 191 bytes and its last byte by a
third value. Insert 768 copies of a fourth value at the midpoint.
The target now has 960 occurrences of bytes absent from the query.
Each edit can introduce at most one. The construction costs 960.
Check both orientations at 959, at 960 and without a cutoff. Replacing
the inserted run with two separated runs of 384 preserves the score
but can spoil the proposed one-gap placement.

For tests available in this checkout, see
[Checking the implementation](README.md#checking-the-implementation).
The counts above describe the development comparisons. The
[benchmark tool](../../tools/edlib-bench/README.md) has its own input
sets and comparison engines.
