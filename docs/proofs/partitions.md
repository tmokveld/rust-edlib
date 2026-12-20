# Proving a global result from local searches

[Global specification](README.md) · [Dispatcher](../../src/certified.rs) · [Witness index](../../src/certified/witness.rs)

There are two different uses for a seed hit. A match can suggest a split
in a feasible script. A **complete** search for witnesses can also prove
that no cheaper placement exists. The first use tolerates missing hits.
The second requires an argument that every relevant competitor leaves
evidence, including a competitor that never visits the proposed split.

The practical aim is to replace a wide search on a long pair by small
searches that can each justify a lower bound. An exact match alone
does not establish that an optimum passes through it. Repetitions can
supply many equally plausible placements.

Related uses of local evidence include Ukkonen's
[q-gram filters](https://doi.org/10.1016/0304-3975%2892%2990143-4)
and the [chaining seed heuristic](https://doi.org/10.1093/bioinformatics/btae032)
of Groot Koerkamp and Ivanov, which bounds the remaining cost in A*
search. The arguments below explain how this library uses seed
evidence to **exclude cheaper placements** while retaining exact
global endpoints.

## Partitions

Suppose a sequence of paired cuts from origin to sink has increasing
query coordinates and nondecreasing target coordinates. Find the optimal
price `dᵢ` between each pair of successive cuts. Concatenation gives a
script of price `U = Σ dᵢ`.

Any competing path splits at the same **query** coordinates. It may use
entirely different target coordinates. Assign each target-only step at
a boundary to exactly one neighboring piece, preserving order. Now the
competitor's piece costs sum to its price. To beat `U`, some piece has
to cost at most `dᵢ−1`.

[`piece`](../../src/certified/partition.rs) excludes that possibility
using a prefix search for the first piece, a suffix search for the last
and a placement search for each interior piece. Zero-price pieces need
no check. A proof for every piece forces `U` to be optimal within the
covered budget. Even a partial sum is a lower bound on every competing
path within that budget. If a cut is reopened, the implementation restores
the earlier cumulative price and proves the replacement pieces afresh.

### Which budget was covered?

Use diagonal `z = j−i` and signed final displacement `Δ = |T|−|Q|`.
Every path of price at most `H` satisfies

```text
|z| + |Δ−z| ≤ H
```

at every vertex. The index need only cover this envelope. A strip
may include extra candidates without compromising the proof. The
implementation caps the horizon by the smaller input length divided
by eight, rounded down. A score search may narrow it further using its
ceiling. This limits the target range inspected without shrinking the
query strip needed for retries.

If a certified prefix costs more than `H`, there is no path through
`H`. When `H` covers the caller's cutoff that proves a miss. If `H`
is an internal, smaller cap, the algorithm must decline. When the
whole proposed script costs at most `H`, all cheaper competitors are
in scope. The path variant retains the original search horizon and
replays known piece prices into a coalescing output after releasing
the index.

## Why witnesses survive

Let a query piece contain `s` disjoint full eight-byte seeds. Use the
first `R = s−3` starts, leaving room for a group of four. Split a
competitor of cost at most `k` at the seed boundaries. Charge any
target-only steps at the boundaries once. A final partial query seed
does not increase the cost available to the full seeds.

### A seed followed by a cheap continuation

After `j` full seeds write `A(j) = j − cost_so_far`. Start at zero,
end at least at `s−k`, and rise by at most one per seed. For each
integer `r` from zero through `s−k−4`, take the **last** `j` for which
`A(j) = r`. All later values exceed `r`. Otherwise the walk would have
to pass through `r` again on the way to its final value.

There are at least four full seeds left. Every following prefix of
`u` seeds costs strictly less than `u`. In particular the first seed
matches literally, the second costs at most one, and the three after
the first together cost at most three. These are precisely the
necessary continuation tests in [`possible`](../../src/certified/witness.rs).
Different `r` give distinct starts. At least `R−k` indexed starts
therefore survive.

### Two adjacent exact seeds

On a binary alphabet there are only 256 possible eight-byte strings.
A 16-byte string can distinguish up to 65,536 patterns. Doubling the
length may reduce the cost of following repeated index hits, at the
expense of a weaker survival bound. A score-only
alternative indexes pairs of consecutive seeds. An edit assigned to
one seed can spoil at most two indexed pairs, even when it occurs at
a boundary. Two consecutive zero-cost seeds are a contiguous literal
sixteen-byte match. At least `R−2k` distinct starts survive.

For example, a 64-byte piece has eight seeds and five indexed starts.
A competitor costing two may spoil four starts. The last surviving
row still has to be represented. It counts even if its literal is
identical to that of another row. Conversely, testing price three
with the same argument would guarantee no surviving row at all.
The local price cap ensures `R−2(dᵢ−1) ≥ 1` before relying on pairs.

The sample used to choose the index need not characterize the input.
Each collision chain is checked against actual bytes. A collision
can consume work or widen an estimate. Exhausting the visit quota
invalidates the scan. [Tests](../../src/certified/partition/pair_tests.rs)
enumerate placements, inject edits at seed boundaries and reuse storage
after a refused scan.

## From row counts to a placement interval

Store the smallest and largest witnessed diagonal for each start. The
resulting interval may contain holes. Since changing diagonal by one
costs at least one, **both** endpoints of a placement costing at most
`k` are within `k` diagonals of every surviving witness used by it.
Intersect row intervals with a valid global envelope, then expand them
by `k` on each side.

If `L` distinct rows must survive, each endpoint lies in at least `L`
expanded intervals. It must be at or above the `L`-th smallest left
edge and at or below the `L`-th largest right edge. Count tied edges
separately. Having fewer than `L` rows or crossed bounds proves
absence. Otherwise these outer bounds give a safe target slice for an
exact infix search. A slice too wide for the work allowance is a reason
to stop the proof. No hole or clipped extremum is taken as a match.

### Limits of the index

[`partition::solve`](../../src/certified/partition.rs) can use pairs
when the first 128 query bytes contain exactly two distinct values and
no recovery cuts are requested. The sample may be misleading. Literal
comparisons, the allowance of two lost rows per edit and the same
refusal rules still apply on the rest of the input.

A partition requires both lengths in `[65,536, 1,048,576]` and a
length difference at most one eighth of the shorter length. A query
strip spans at most a quarter of that length, so it has at most 32,768
full seeds. One-based links fit in `u16` with zero reserved for an
empty chain. Diagonals and their local expansions fit in `i32`. Both
index variants use one row per indexed start and at most 65,536 bucket
heads. Clipping the target search by a smaller horizon reduces the
number of windows inspected. It leaves the query strip and its
storage allowance unchanged.

## A corridor and its first missing edge

The [corridor solver](../../src/certified/corridor.rs) can instead
evaluate a sequence of overlapping rectangles. A pilot proposes a
route. A separate [evidence pass](../../src/certified/corridor/evidence.rs)
computes suffix lower bounds. Here is why a restricted score can
eventually certify an unrestricted answer.

Take a path leaving the rectangles and look at the tail `v` of its
**first** missing edge. Its prefix stayed inside, so the restricted
minimum `G(v)` is at most its actual prefix price. Let `H(v)` bound
the cost of completing that path from below, including the missing
edge and allowing any later re-entry. Then the path costs at least
`G(v)+H(v)`. It is safe to discard a whole boundary interval if its
minimum possible sum cannot improve the attainable result. To exclude
a path *through* a cutoff, the lower bound must strictly exceed that
cutoff. A price without a recoverable path also requires preserving
the possibility of a tie until a path is found.

The [forward pass](../../src/certified/corridor/forward.rs) checks
the retired part of each incoming boundary and the far target wall.
The former can lose query-only and diagonal edges, the latter
target-only and diagonal edges. The shared corner is accounted for at
the next cut. Grouping rows by a common optimistic bound is safe.
Inconclusive groups need refinement, more space or fallback.

For a suffix made of whole pieces, consider the first piece cheaper
than its exclusion price. The skipped pieces must pay their prices.
Reaching the cheap piece's placement interval also costs diagonal
drift. The same edits may pay both, so take their **maximum**. The
cheap piece's own floor and the later suffix are disjoint and may
then be added. Minimize over the possible first cheap piece and the
case in which every piece pays its exclusion price. A partially
consumed piece cannot contribute its entire floor again.

The index, saved boundaries and replay signs have separate space and
work limits. Reaching one without completing the proof returns control
to the ordinary solver. [Corridor tests](../../src/certified/corridor/tests.rs)
exercise the restricted search, refusals and recovery.

## When to pay for the proof

[Admission](../../src/certified.rs) compares the excess of the current
ceiling above the mandatory length difference with the cost of setting
up the index. It limits that difference to one twelfth of the shorter
length and may decline after sampling ends, the interior or repeated
seeds. In the eligible range a score partition starts at an excess of
1,536 instead of the former 3,072. Both thresholds scale by 3/2 when
the AVX-512 backend is available, since the alternative band can use
wide strips. Below the old threshold a failed partition goes straight
back to the ordinary solver. Path admission keeps its previous base
threshold of 2,304.

This policy changes the choice and order of solvers. The partition
proof, the corridor proof and recovery were already present in 0.12.0.
The changes tested here are earlier admission, an alternative index
for scores and clipping the horizon of the target scan. None requires
a particular cut to lie on an optimal path.

### Measurements

The table gives [paired ratios](measurements.md) on the original 448
public requests. The first two comparisons ran on EPYC 7763 portable
and EPYC 9V45 SIMD. The third ran on EPYC 9V45 portable and EPYC 7763
SIMD. Values in each pair are portable / SIMD.

| Change | Faster calls | Sum | Worst |
| --- | ---: | ---: | ---: |
| Admission, `f26ef0fd` → `fd173d85` | 209 / 217 | 0.8168 / 0.5748 | 1.345 / 1.218 |
| Adjacent pairs, `fd173d85` → `614b60d8` | 195 / 169 | 0.8660 / 0.9530 | 1.575 / 1.642 |
| Horizon, `7d695472` → `8f1ccb47` | 237 / 204 | 0.9579 / 0.9618 | 1.193 / 1.377 |

The first two rows depend heavily on a few long calls. In the SIMD
admission test a loose request on 250,000 and 249,899 bytes fell from
133,107,534 Myers word updates to 1,009,081. Its time fell from 173.1
to 6.5 ms. A tight miss on 196,608 and 196,505 bytes instead rose
from 6.25 to 7.61 ms. Earlier admission increased peak live heap by
as much as 318,984 bytes on a single request.

Only four requests changed their word counts or partition attempts
or successes in the adjacent-pair comparison. They used the same
196,608 and 196,505 byte binary pair with four different limits.
All four improved, with summed ratios of 0.1581 and 0.3966. This is
limited evidence for other binary inputs. Across the horizon comparison,
66 calls on each host attempted partitions. Of these, 60 improved on
each host, with summed ratios of 0.9373 and 0.9423.
