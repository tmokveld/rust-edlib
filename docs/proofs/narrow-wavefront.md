# A wavefront indexed by excess budget

[Global specification](README.md) · [Implementation](../../src/aligner/global/wave.rs) · [Direct tests](../../src/aligner/global/wave/tests.rs)

Suppose the trimmed query and target have lengths `m ≤ n`. Write `g = n − m`.
In a **trial** at inclusive limit `g ≤ k ≤ n`, let `s = k − g`. We want
one of three results.

1. An exact price `d ≤ k`.
2. After a complete miss, bounds enclosing the exact price.
3. A refusal to attempt the computation, with no new information.

The caller may have a larger limit. A miss at the trial limit can be useful
even when it cannot answer the caller.

A length difference can dominate the edit price. If a target contains one
long insertion and a few other edits, budgeting for all diagonals that
can be reached from the origin wastes space. The other endpoint also
constrains every feasible path.

The two ingredients are a price threshold, as in Ukkonen's
[Algorithms for approximate string matching](https://doi.org/10.1016/S0019-9958%2885%2980046-2),
and the furthest reachable point per price and diagonal. For a related
affine treatment see Marco-Sola et al.,
[Fast gap-affine pairwise alignment using the wavefront algorithm](https://doi.org/10.1093/bioinformatics/btaa777).
Here each edit costs one. There is no open-gap state, and the endpoint
constraints can be applied before taking each step.

## Which diagonals can matter?

Use diagonal `a = i − j` at prefix vertex `(i,j)`. In layer `d` the
prefix has budget `d`. Any completion using the remaining `k − d` edits
must satisfy two length inequalities.

```text
|a| ≤ d                      |a + g| ≤ k − d
```

A path spending less than `k` satisfies these inequalities when we take
`d` to be the cost spent so far. With `z = a + d` the intersection is

```text
max(0, 2d − k − g) ≤ z ≤ min(2d, k − g).
```

This has at most `s+1` entries. For example, with 1,000 extra target
bytes and a limit of 1,003 the whole frontier has at most four live
entries per layer. A literal insertion of length 1,000 still takes
1,000 layers. The saving is in **width**.

## What a reach means

For the proof, extend the grid indefinitely. Outside the real rectangle
there are no free matches. Every further edge costs one. The recurrence
and the [diagonal monotonicity lemma](README.md#two-useful-inequalities)
still hold. Values inside the rectangle are unchanged because coordinates
never decrease.

For each retained diagonal, store the largest query coordinate `i`
reachable at cost at most `d`, followed as far as possible by free
matches. All earlier nonnegative vertices on that diagonal are affordable
by monotonicity. Thus a reach beyond an edge is meaningful. It certifies
every earlier real vertex on the same diagonal, without reading any
nonexistent bytes.

At layer zero the only reach is zero. The core is nonempty and its first
pair differs. At layer `d > 0` the predecessors for a charged edge are

| Last charged edge | Previous diagonal | Previous index | New query coordinate |
| --- | --- | --- | --- |
| Delete | `a − 1` | `z − 2` | previous reach + 1 |
| Substitute | `a` | `z − 1` | previous reach + 1 |
| Insert | `a + 1` | `z` | previous reach |

Take the maximum and extend along the diagonal through consecutive
matches. Charging a substitution on equal bytes is harmless because the
same move costs zero. At least one predecessor exists. For positive `a`
choose deletion, for negative `a` insertion, and for zero substitution.
Each choice satisfies the preceding prefix constraint and changes the
suffix displacement by at most one.

**Soundness.** Each candidate starts at an affordable predecessor, spends
at most one, then takes free matches. Its stored end is affordable.

**Completeness.** Consider a path of cost at most `d` to any vertex on a
retained diagonal. If it uses a charged edge, stop just before its last
one. The preceding diagonal passes both tests for layer `d−1`. Its
prefix cost is at most `d−1` and the displacement test loosens by one.
The corresponding stored predecessor reaches at least as far. Taking the
same edge therefore lands at or beyond the start of the final matching
run. From there it can reach the end of that run, or has already passed
it. A path with no charged edge remains at the origin because the first
bytes disagree. This also lies behind the reach whenever its diagonal
is retained. Induction establishes the invariant.

## Decoding a hit or miss

The sink is on `a = −g`. It first becomes eligible at `d = g` and
remains eligible. The first layer reaching `i ≥ m` there proves the
optimum. An earlier script would have reached the sink in its own layer.

If layer `k` misses, its only diagonal is `−g`. Write its reach as `i`.
It is real since `i < m` and `j = i+g < n`. The remaining tails both
have length `m−i`, so pairing them gives

```text
k + 1 ≤ D(m,n) ≤ k + (m − i).
```

The upper bound need not improve the trivial bound `n`. It remains
valid. If only one pair remains, the two bounds coincide. Another
useful case occurs when a separate feasible script costs `k+1`. The
miss proves that script optimal without running layer `k+1`.

## Representation and scheduling

[`fill`](../../src/aligner/global/wave.rs) stores `i+1` at `f[z+2]`.
Zero marks absence. The three candidates are `f[z]`, `f[z+1]` and
`f[z+2].saturating_sub(1)`. A missing entry contributes zero and cannot
beat an existing candidate. Descending order leaves the previous layer's
three slots intact until all their users have read them. Both interval
ends move monotonically. Any missing predecessor below the interval is
in the two permanent zero slots when the lower end is just starting to
move, and slots beyond the old upper end have never been written.
Once the lower end is positive it advances by two per layer.

For any reached vertex `i ≥ max(0,z−d)`, so computing `j = i+d−z`
cannot underflow. A reach consumes at most `m` real query matches and
`d` charged steps. The checked bound `m + 2n + 128 ≤ isize::MAX`
covers `i+d`, `2d`, `k+g` and the offset encoding. Each extension checks
both slice ends. The packed version XORs two complete little-endian
eight-byte words and divides the trailing zero count by eight. A zero
XOR consumes all eight bytes. Sampling to select the extension routine
has no bearing on equality.

The stack buffer holds 195 machine words for excess through 192.
Wider trials may reserve up to 2,051 words. A failed reserve leaves the
previous information intact. There are at most `k(s+1)` charged updates
plus the cost of comparing literal runs. No layer history is needed for
a score.

For a fixed `a` the eligible layers are consecutive, from `|a|`
through `k−|a+g|`. The substitution predecessor on that same diagonal
advances at least one row beyond its previous reach. Consequently the
extensions on that diagonal consume each matching pair at most once.
Across the trial at most `g+2 floor(s/2)+1 ≤ k+1` different diagonals
are eligible. This bounds the successful matches by `m(k+1)`, with
constant additional lookahead per update. Long literal runs can still
dominate the work on repetitive inputs.

## Choosing the next search

[`search`](../../src/aligner/global/wave.rs) can stop after a pilot,
start a wider trial, or return bounds to
[`long_score`](../../src/aligner/global.rs). Progress estimates and
CPU feature tests only choose among these options. A wider trial starts
at layer zero. Myers can skip prices below the proved lower bound and
use a feasible price as a ceiling. It builds its own state. The
`GlobalProbe` entry points let an outer solver finish without repeating
this automatic wavefront probe.

The literal score path tries the wavefront only for a fresh
search with `m ≥ 512` and `g ≤ m/8`. Define `w = floor(m/64)`. A trial
can cover the whole request when the excess is at most 16, or when
the price ceiling lies between 57 and `min(w,192)`. Otherwise a pilot
requires at least 4,096 paired bytes. A large displacement
(`g > w/2` and `g > 96`) normally starts with eight extra edits and
limits a second trial to 192 extra edits. A balanced search can widen
further, up to `min(w,2048)`. When [x86 vector strips](../../src/kernel.rs)
are available, a displaced request with excess above `floor(m/128)`
and at most 192 goes directly to the other solvers.

A pilot that misses gives its exact reach `r` on the final diagonal.
For pilot excess `p`, the projected excess is approximately
`(p + floor(p/2)) × m / r`. This includes a 50% margin for uneven
progress. Extrapolation requires `r ≥ floor(m/24)`. The code uses
saturating multiplication here because the estimate affects only
scheduling. A cluster of edits can still make the estimate poor. The
scheduler can also count substitutions at zero displacement or
compute a
[feasible gap placement](literal-certificates.md#a-feasible-gap-at-an-unknown-position)
to bound the price. For example, if a script costs `g+193`, a complete
miss at `g+192` proves its optimality. Neither a poor estimate nor a
failed placement rules out a cheaper script with several gaps.

A wide displaced retry with excess `v` can require roughly `g × v`
reaches. A banded pass has a different unit of work, roughly
`g × w` word updates when the displacement dominates. Some vector
kernels process at least four independent words per strip. Long
extensions also charge each reach for more byte comparisons. The
following policy uses those differences only to decide **whether to
retry**.

A long displacement can make weak evidence look like substantial
progress. Suppose, as a model, that every byte in the two streams
is an independent, uniform draw from the same two values. A greedy
scan for the next query byte succeeds on each target draw with
probability one half. It skips one target byte per match on average.
Thus `g` skips can accompany about `g` matches even in unrelated text.
The wavefront can choose different paths and real inputs need not
follow this model. Using the same 50% margin as in the extrapolation,
the pilot is considered short if `r < max(floor(m/16), g + floor(g/2))`.
Since admission requires `g ≤ m/8`, this sum cannot overflow.

For a short pilot with `v > floor(w/8)`, the scheduler compares `v` with
`w` or, on x86 with vector strips, `floor(w/4)`. It can return the
existing bounds if that allowance is exceeded or frequent matches
suggest costly extensions. The match estimate counts equal pairs one
and two bytes apart in eight ten-byte samples spread across the shorter
string. Each sample contributes at most eight, so one sample alone
cannot reach the threshold of sixteen. No estimate changes the proved
bounds. The sample stays within the slice because each of the eight
intervals has at least 64 bytes.

### When the fallback band is wide

A loose ceiling can make the next Myers pass much more expensive than
its initial unbounded band. In [the displaced search](../../src/aligner/global/wave.rs),
let `c` be the active ceiling, `L = 192` and `t` the longer length.
Suppose the remaining ceiling above `g` still exceeds `L` after the
pilot and any placement scan. A second trial can stop at `L` even if
the padded forecast exceeds it, under all of the following conditions.

* `c < t` and `g + L ≤ floor(c/4)`. This compares the trial depth
  with the band budget, allowing for four words per vector strip.
* `L < w`. A layer with at most `L + 1` reaches then fits within
  the shorter length in words, rounded down.
* `r ≥ ceil(m/24)`. The unpadded forecast `8m/r` fits through `L`
  since `L/8 = 24`. Integer division avoids evaluating `8m`.

In this case the width comparison alone cannot veto the trial on x86.
The frequent-match check still applies to a short pilot above `w/8`.
The guard uses `c/4` to avoid multiplying by four. Adding `L` is safe
because `g + L` is below the current ceiling. The stack array already
holds `L+3` entries, including sentinels.

This is a work estimate. For example, long matching runs can precede
a dense suffix. A miss through `g+L` proves only that the distance is
at least `g+L+1`. A feasible upper bound survives, and the complete
search resolves the remaining interval. The
[boundary test](../../src/aligner/global/wave/tests.rs) exercises both
sides of the fourfold threshold, both input orders and a failed retry.
See [the paired measurements](measurements.md#loose-cutoffs-on-apple-silicon).

### Short progress on repetitive inputs

In the [binary shift regression](../../src/aligner/global/wave/tests.rs),
`m = 8,192` and `g = 896`. A pilot through `g+8` advances 934 query
bytes. This exceeds `floor(m/16) = 512` but falls short of
`g + floor(g/2) = 1,344`. A single-gap script supplies a ceiling of
`g+96`. The match sample and cost estimate favor passing bounds
`[g+9, g+96]` to the remaining search. The test constructs 992 bytes
absent from the query, so its expected answer follows independently
from the symbol count.

The scheduler applies the work estimate **after** choosing the second
trial width. It may come from a feasible script, the caller's
cutoff or an extrapolation. Each has the same geometric cost at the
same width. Testing only when a placement succeeds misses expensive
tight cutoffs. Testing before limiting a proposed excess of 193 to
192 can also price an update that would never execute. A refusal here
returns the pilot's lower bound and the best feasible upper bound
retained so far. If they differ, the remaining solver must still settle
the request.

An alternative (`7cd0ac18`) defines short progress solely by the
one-sixteenth threshold and exempts widths through `floor(w/4)` from
the test, even on repetitive inputs. Above that threshold
a short pilot gives way to vector strips when they are available.
Without such strips a second trial through `w` remains possible when
the sample is sparse. This treats a reach on frequent matches as
costing four scalar words instead of eight. It changes the cost
estimate only. A wider trial still begins at the origin and a refusal
preserves the same bounds.

## Measurements of displaced searches

The first comparison added the trial and the bound handoff to 0.12.0
(`dc5d2e9b` → `a3406c38`). These are [paired public call ratios](measurements.md)
on EPYC 7763, with AVX2 available in the SIMD build. Later scheduling
and literal-scan changes are excluded.

| Requests | Build | Faster / slower / tied | Median | Sum | P95 | Worst |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 448 original | Portable | 246 / 200 / 2 | 0.9985 | 0.5814 | 1.619 | 2.005 |
| 448 original | SIMD | 239 / 203 / 6 | 0.9990 | 0.6410 | 1.618 | 2.554 |
| 48 structural | Portable | 36 / 12 / 0 | 0.1350 | 0.2938 | 1.029 | 1.035 |
| 48 structural | SIMD | 36 / 12 / 0 | 0.2062 | 0.3471 | 1.059 | 1.400 |

The high percentiles include calls whose earlier literal certificate
already settled the score. These whole-call regressions cannot all be
attributed to wavefront work. Limiting speculation after a failed pilot
(`0f1e5ae6` → `bfc73741`) reduced the summed time on 208 shifted and
periodic controls to 0.9458 on EPYC 9V74 portable and 0.9761 on EPYC
9V45 SIMD. The worst ratios there were 1.348 and 2.161.

The [single-gap upper bound](literal-certificates.md#a-feasible-gap-at-an-unknown-position)
was tested separately (`51ec22d6` → `7d695472`). In 504 requests, the
shorter length ranged from 4,096 to 65,536, with displacement from
240 to 2,048. Changes were spread out or clustered, with either one
insertion or two separated insertions. The summed ratios were 0.6912
on EPYC 9V45 portable and 0.6711 on EPYC 7763 SIMD. For the 168
separated cases the respective ratios were 1.0101 and 0.9946.
The worst case was a binary pair with 16,384 and 17,152 bytes, one
insertion and 192 other changes. Its ratios of 4.059 and 4.598 show
the risk of spending an improved ceiling on a second wavefront.

Estimating extension cost after a successful placement
(`b276c1bd` → `74894a7a`) brought summed ratios of 0.9483 on those
504 requests and 0.9220 on 576 further requests with different match
frequencies, on EPYC 9V45 SIMD. The worst ratios were 1.138 and
1.043. The vector discount alone compared with `a07d8ea4` increased
the summed time on the latter panel to 1.062. Hardware features are
an imperfect estimate of the cost of a particular band.

Using the earlier threshold of one sixteenth, moving the test from
successful placements to all proposed second displaced trials
(`e2f9b7c6` → `91c7e5a1`) gave these ratios on Xeon 6975P-C. Only the
last column uses the worst single request. The other columns compare
summed times.

| Build | Original | Structural | Independent | Split | Extension | Worst extension |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Portable | 1.0092 | 0.9998 | 1.0093 | 0.9709 | 0.9276 | 3.975 |
| SIMD | 0.9999 | 0.9991 | 0.9958 | 0.9601 | 0.9053 | 3.107 |

This reduced the number of extension requests taking over 1.5 times
the 0.12.0 time from 63 to 18 portable and 43 to 18 SIMD. The trade-off
depends on width. At short length 8,192 and true excess 31 all ten
extension requests whose frontier work changed slowed down on both
builds. At length 24,576 and excess 193 all eight affected portable
requests and all 19 affected SIMD requests improved.

Exempting widths through `floor(w/4)` from this test
(`91c7e5a1` → `7cd0ac18`) changed frontier work in 14 of the split
requests and 40 extension requests. The table gives summed ratios
over these subsets and the complete panels. The changed subsets
show opposite effects on split and extension requests.

| Build and host | Changed split | All split | Changed extension | All extension |
| --- | ---: | ---: | ---: | ---: |
| Portable, EPYC 9V45 | 1.3895 | 1.0155 | 0.5527 | 0.9546 |
| SIMD, EPYC 9V74 | 2.1969 | 1.0559 | 0.6552 | 0.9691 |
| AVX2, EPYC 9V45 | 1.2292 | 1.0063 | 0.4953 | 0.9502 |
| AVX-512, Xeon 8573C | 2.9023 | 1.0932 | 0.9897 | 1.0018 |

For example, with AVX2 all 40 affected extension calls improved.
With AVX-512 all 14 affected split calls slowed down. The wider
allowance did not give a consistent benefit across the panels.

### Accounting for shifted matches

The baseline for this comparison used one sixteenth of the short input
as the progress threshold. The next change (`91c7e5a1` → `06b79ae5`)
also asks for at least `g + floor(g/2)` bytes before treating a pilot
as evidence of good progress. The comparison retains the earlier
width allowance for frequent matches. The first five time columns
below compare sums. The last gives the worst extension ratio.

| Build and host | Original | Structural | Independent | Split | Extension | Worst extension |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Portable, EPYC 9V45 | 1.0080 | 0.9990 | 1.0016 | 1.0035 | 0.8871 | 3.301 |
| SIMD, EPYC 9V74 | 0.9966 | 1.0021 | 0.9998 | 0.9871 | 0.8803 | 2.193 |
| AVX2, EPYC 7763 | 1.0088 | 1.0328 | 1.0170 | 0.9974 | 0.9022 | 2.315 |
| AVX-512 build, portable fallback, EPYC 7763 | 0.9912 | 0.9755 | 0.9873 | 0.9874 | 0.9248 | 2.835 |

On the extension panel, the number of wavefront cells or Myers words
changed on 32 portable calls and 28 SIMD calls. Of these, 24 and 20
improved. Across all changed calls the summed ratios were 0.4285 and 0.2996.
Worst ratios were 3.301 and 2.193, respectively. For example, the
portable build took 143.11 μs in place of 43.35 μs on a binary
8,192 / 8,704 tight miss at cutoff 542. Version 0.12.0 took 134.07 μs.
Every changed extension call switched from no allocation to at least
one. The largest additional heap requirement was 18,432 bytes.

On the split panel, the number of wavefront cells or Myers words
changed on 38 portable calls and 32 SIMD calls. Of these, 14 and 20
improved. Across all changed calls the summed ratios were 0.7706 and 0.6994.
Worst ratios were 1.528 and 3.775, respectively.

The change helps with a misleading pilot. On a 24,576-byte binary
core with 1,536 extra target bytes and 159 changes, the pilot consumed
1,548 query bytes. This barely cleared the old threshold of 1,536.
The higher threshold of 2,304 prevented a second trial that would
have used 258,559 further reaches. At the inclusive optimum of 1,695,
time dropped from 2,700.0 to 585.4 μs with SIMD on EPYC 9V74.
Version 0.12.0 took 507.1 μs on this call.

The opposite outcome occurred for two separated insertions into a
16,384-byte string drawn from 32 symbols, with 768 inserted bytes and
129 substitutions. The shorter string was passed second. Progress of
1,040 bytes exceeded 1,024 but fell below 1,152. The sample indicated
infrequent matches. At a loose cutoff of 2,945, the x86 estimate
still declined the proposed second width of 192. On the same EPYC
9V74 SIMD build this replaced 169,831 reaches with 6,952 reaches and
661,824 Myers word updates. That call needed 73,728 extra heap bytes.

| Bound on this pair | 0.12.0 μs | Earlier threshold μs | Revised threshold μs |
| --- | ---: | ---: | ---: |
| Unrestricted | 390.07 | 301.41 | 409.23 |
| 896, tight miss | 358.45 | 200.99 | 371.06 |
| 897, tight hit | 359.83 | 359.70 | 360.76 |
| 2,945, loose | 1,098.10 | 296.08 | 1,117.75 |

The 3.775-fold increase on the loose call is relative to the earlier
threshold. The ratio to 0.12.0 is 1.018. On the tight hit, both
versions went directly to AVX-512F. One way to refine the estimate
would be to account for the width of the fallback band as well as the
cost of the proposed second trial.

## Experiment with direct continuation

The default path passes **bounds** to a fresh Myers search. A separate
[experimental implementation](https://github.com/tmokveld/rust-edlib/blob/aa617217285dc4948f204b6ed372c708b8627f97/src/aligner/global/wave.rs)
instead uses every retained reach at price `d` and one
[reversed word](https://github.com/tmokveld/rust-edlib/blob/aa617217285dc4948f204b6ed372c708b8627f97/src/word.rs)
to try to finish the existing trial. Suppose the sink has not yet
been reached. Every qualifying optimum passes through a retained
diagonal after its first `d` paid steps. Moving to the furthest
affordable real vertex there cannot increase the residual price,
by diagonal monotonicity applied in reverse. Conversely, joining any
such reach to a suffix gives a script costing at most `d` plus the
suffix price. Minimizing over these reaches is therefore sufficient
to answer the trial.

If a suffix needs `64+h` rows with `h > 0`, dropping `h` leading pairs
gives a lower bound. Charging one substitution per omitted pair gives
an upper bound. There is a tighter lower bound when the reach ends
at a mismatch. Let `R(a,b)` be the price of the last `a` query and
`b` target bytes. The remaining budget is less than 64, and the length
difference is at most that budget. Thus if the residual lengths are
`64+h` and `b+h`, then `b ≥ 1`, and

```text
R(64+h,b+h) ≥ 1 + min(R(64,b), R(64,b+1), R(64,b−1)).
```

The first charged move is a substitution, deletion or insertion.
Drop `h−1`, `h−1` or `h` further leading pairs respectively to obtain
the three lower bounds. This step requires both tails to start at the
end of the extended reach. An arbitrary earlier pair might match.
When the minimum bounds still disagree, the forward search continues
with its saved array. A minimum clipped to one past the trial limit
proves only a miss.

At caps through 192 the experiment tested a single layer with 32 to
48 edits left, when the endpoint diagonal had 16 to 64 bytes left.
It kept 129 columns and 256 masks in fixed storage. Compared with
`f26ef0fd`, `aa617217` reduced the summed time on 1,120 requests to
0.9797 on Xeon 8370C portable and 0.9931 on EPYC 9V45 SIMD. A separate
256-request panel included 112 inconclusive attempts. Their summed
ratios were 1.0987 and 1.1692. Only two and eight of these calls
improved, respectively. The mixed results and extra state argue for
leaving this approach out of the production scheduler.
