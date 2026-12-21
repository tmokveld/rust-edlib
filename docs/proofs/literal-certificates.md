# Literal score certificates

[Global specification](README.md) · [Code](../../src/aligner/global.rs) · [Regression tests](../../src/aligner/global/tests.rs)

In this note bytes compare by value and the endpoints are fixed.
Let `m ≤ n` be the lengths of the trimmed inputs `Q,T` and `g = n−m`.
Bounds refer to the cost of a **complete** alignment.

When some substitutions are unavoidable, a scan of the input can
certify the score without evaluating any dynamic programming columns.
A second situation favors a scan for a different reason. A target twice
as long as the query forces a wide conventional band even when only one
or two edits are needed beyond the length difference.

## Count the bytes an edit can supply

For any fixed set of byte values `B`, let `C(S)` count the bytes of
`S` in `B`, including repetitions. One edit increases `C` by at most
one. Thus `C(T)−C(Q)` is a lower bound. This works even if a competitor
aligns entirely different pairs.

Counting with multiplicity also underlies the filters in Ukkonen's
[work on q-grams](https://doi.org/10.1016/0304-3975%2892%2990143-4).
Here the counted units are individual bytes. The proposed script
chooses a set whose count may prove that very script optimal. No index
of longer substrings is required.

Pair `Q` with the first `m` bytes of `T`. For mismatching pairs collect
the source values in `A` and the target values in `B`. Add every value
in the remaining target tail to `B`. Suppose `A` and `B` are disjoint.
The paired matches cancel in the count, each mismatch contributes one,
and each tail byte contributes one. The lower bound equals the price
of the diagonal substitutions followed by the tail insertions. Hence
that script is optimal.

For example, `Q = abca` and `T = abdad` yield `A = {c}` and `B = {d}`.
The two occurrences of `d` force two edits. If the last byte were `c`
instead, the tail test would fail. A conflict simply withdraws the proof.

[`certified_diagonal`](../../src/aligner/global.rs) uses a table with
one tag per byte value. A zero tag means unseen. On a mismatch `x,y`,
reject the proof if `x` already has a target tag or `y` a source tag.
Otherwise give `x` a source tag and `y` a target tag. These writes cannot
conflict because `x ≠ y`. Thus the table represents disjoint sets after
each accepted mismatch. The final tail only needs testing against the
completed source set. The table occupies 256 bytes and needs no heap
storage.

### Finding the mismatches in a word

Take two full eight-byte words in little-endian order and call their
XOR `X`. Let `L` have value 127 in every byte. The marker word is

```text
(((X & L) + L) | X) & !L
```

Each byte contributes at most `127 + 127 = 254` to the addition.
There is no carry between bytes and no overflow of the word. The
sum sets the high bit exactly when a low bit of that byte was nonzero.
The OR also marks a difference in the high bit itself. The final mask
therefore leaves bit `8j+7` set exactly when byte `j` differs.

For nonzero markers, divide the trailing zero count by eight. The
result `j` is between 0 and 7. Both slices have at least eight bytes
starting at `i`, so the differing pair at `i+j` is in bounds. Clearing
the lowest set bit visits each mismatch once, in input order. This
preserves the first conflict, the first prefix exceeding a cutoff
and the exact run boundaries, including a run spanning two words.
Fewer than eight remaining pairs are checked individually. A mismatch
then uses the same rule with a single marker at bit seven.

After one equal word, a successful 16-byte comparison proves two
more words equal. A mixed word followed by these three equal words
occupies one 32-byte chunk. [`matching_words`](../../src/aligner/global.rs)
can now skip whole equal chunks of 512 bytes on x86-64, then 32 bytes
on all targets. Failed comparisons consume no bytes. The first mixed
chunk remains available to the word scan. This avoids a separate
byte-by-byte rescan of a partial match. The scan always advances by
at least one byte and never reads past the shorter input. Skipping
equal pairs preserves both the counts and the absolute indices used
to identify runs.

### Stopping at a prefix

Suppose the first `r` paired positions prove `h` mismatches by the same
count, without examining the rest. Stop a competing path when it consumes
the first `r` target bytes. If it has used at most `r` query bytes, it
has gained at least `h` target-class bytes. If it has used `r+x`, it
can have gained as few as `h−x`, but the suffix length difference then
costs at least `g+x`. In either case the total price is at least `h`.
As soon as `h > k` the bounded search can report a miss. The prefix
count need not be the full distance.

### Leaving the first mismatch out of the sets

On equal-length prefixes starting with unequal bytes, the first edge
must cost one. Suppose the remaining paired positions prove a count
difference `h` for their own set `B`. Inspect the three possible first
edges.

- A substitution leaves exactly that difference.
- Deleting the first query byte leaves the entire target. It contains
  at least as many `B` bytes as its suffix, so at least `h` further
  edits are required.
- Inserting the first target byte leaves one extra query byte. That
  byte may lower the difference to `h−1`. A later deletion is mandatory
  to restore equal lengths. A deletion cannot increase the count, so
  the remaining script still costs at least `h`.

The diagonal pays exactly `1+h`. For an early miss, use
[monotonicity on the diagonal](README.md#two-useful-inequalities)
to transfer the prefix bound to the full equal-length pair. The proof
does not license ignoring both ends. For instance `abc` and `bca`
need only two edits despite three unequal pairs.

Equal lengths matter here. For `AB` and `BAX`, overlooking the first
pair would leave the disjoint mismatch `B → A` and tail `X`, appearing
to certify three edits. Inserting `B` first, matching `A` and changing
`B` to `X` costs two. The first insertion no longer forces a deletion.

This relaxation is used by the score scan. A `GlobalProbe` or a direct
trace asks for the complete original classification, including the
first pair and the number of mismatch runs. The distinction also matters
on dimension errors. [`score_diagonal`](../../src/aligner/global.rs)
keeps the original exception only when both lengths agree, the
initial budget is at least 32 and the complete classification succeeds.
A prefix miss, a certified tail or a relaxed first pair cannot bypass
`InputTooLong`.

For ordinary scores, [`checked_diagonal`](../../src/aligner/global.rs)
requires at least 256 paired bytes after trimming. A nonempty tail is
tried only when `g < m` and the call is outside a shared verification
workspace. A last-byte conflict costs a linear scan before the
complete solver runs. These admission rules limit how
often a short verification pays that cost.

### Measurements of literal scans

Each entry is a [ratio of summed times](measurements.md) for fresh
public calls on one host. The hosts are listed in portable / SIMD
order. A ratio below one is faster.

| Change and comparison | Requests | Portable | SIMD |
| --- | --- | ---: | ---: |
| Tail proof, `a3406c38` → `08300b38`, Xeon 6975P-C / EPYC 7763 | 72 conclusive | 0.0273 | 0.0323 |
| Same comparison | 204 inconclusive | 1.0018 | 0.9988 |
| First edit and error guard, `8f1ccb47` → `c95208ca`, EPYC 7763 / 9V45 | 80 distributed | 0.0077 | 0.0093 |
| Same comparison | 80 clustered | 0.0051 | 0.0042 |
| Byte tags and masks, `4490fc44` → `3ac8b4ca`, EPYC 7763 / 9V45 | 596 literal scans | 0.8005 | 0.5931 |
| Skip complete chunks, `3ac8b4ca` → `44376f34`, EPYC 9V45 / Xeon 8573C | 283 spacings | 0.8339 | 0.9151 |

The first two rows separate attempts by outcome on the original and
structural panels. Every conclusive call improved. The slowest relative
result among refusals was 1.454 on the SIMD build. The first-edit
experiment put a single 255 at the start of a periodic query, changed
that byte to zero and introduced 255 later in the target. All 160
requests improved on both hosts. The corresponding ratios on the
original 448 requests were 0.9963 and 0.9893. A rotation of 4,096
bytes took 1.421 times as long on the portable build.

The 596 requests vary lengths from 256 to 65,536, mismatch spacing,
unequal tails and late conflicts. Tags use 192 more stack bytes than
the earlier pair of bitsets. Portable time improved on 386 requests,
with a worst ratio of 1.626. The 283 spacing tests change bytes of a
65,536-byte query at regular intervals and at the last position.
Skipping complete chunks improved 199 portable and 177 SIMD calls,
with worst ratios of 1.665 and 1.465. The SIMD sum on the 596
literal scans rose by 1.7%.

An alternative extracted bytes by shifting the already loaded words
(`a6376c40` → `219f6753`). Over the 596 requests, the ratios were
1.038 on EPYC 9V74 portable and 0.9991 on EPYC 7763 SIMD. Although
the portable spacing total improved slightly (0.9906), 202 of the
283 calls slowed down. The implementation retains direct indexing.

## Paying just above the length difference

There is a useful alternative to indexing a wide matrix when `g` is
large. At vertex `(i,j)` subtract `j−i` from the price. Telescoping
along the script gives these **excess** costs.

| Move | Change in `j−i` | Excess cost |
| --- | ---: | ---: |
| Skip a long byte | +1 | 0 |
| Match | 0 | 0 |
| Substitute | 0 | 1 |
| Skip a short byte | −1 | 2 |

Papamichail and Papamichail describe a related change of gap prices in
[Improved algorithms for approximate string matching](https://doi.org/10.1186/1471-2105-10-S1-S10).
Here the longer string fixes the direction of the potential on the
entire grid. At the sink this is the original score minus `g`. Zero
excess is equivalent to embedding the short string in the long one.
Choosing each earliest matching position leaves at least as much room
for the rest as any other choice. This proves the greedy test in
`subsequence_blocks`, including failure when too few bytes remain.
Empty cores have already been settled by length.

For an unrestricted standalone score on a trimmed core with
`2 ≤ m ≤ 64`, `n ≥ 256` and `n ≥ 8m`, sample the first 32 longer
bytes. Allow a probe when the low six bits of every shorter byte occur
in the sample. Below `32m`, require at most eight distinct sample
codes. The scan compares literal bytes through at most
`max(⌊n/4⌋, 6m)` positions, at most three quarters of the longer core.
These checks estimate work. A successful embedding
through position `j` costs `j − m`. Inserting all `n − j` remaining
bytes attains the length bound `n − m`. A failed prefix probe cannot
exclude a later embedding. Run the original single-word solver on
the entire trimmed core in that case. A restrictive cutoff and an
explicit probe handoff keep their own routes.

After a failed **full** embedding, `small_excess` can decide excess one or two
using only three prefix lengths. At column `j` let `F[e]` be the
longest short prefix attainable at excess at most `e`. Initially the
three lengths are `0,0,1` on a nonempty short string. The last value
allows a deletion even before the first target byte.

When reading a new long byte `b`, let `advance(i)` be `i+1` if the next
short byte matches `b`, and `i` otherwise. A completed prefix stays
complete. Using primes for the new column, the update is

```text
F'[0] = advance(F[0])
F'[1] = max(advance(F[1]), F[0]+1)
F'[2] = max(advance(F[2]), F[1]+1, F'[0]+1)
```

Skip and match give `advance`. Matching from a smaller prefix cannot
beat skipping from the greatest prefix. A substitution advances the old
frontier at one lower excess. A deletion advances the **current** column's
free frontier. These exhaust the possible last moves. The frontiers are
nested, so the implementation can stop on completion at one before
indexing any completed short prefix. A completion at two must still
allow a later completion at one. All remaining long bytes can be skipped
for free.

This takes constant additional space and linear time. Failure excludes
only the excesses actually tested. With a larger cutoff, the ordinary
solver must continue.

For example, take `Q = A^r X B^r` and `T = Z^u A^r B^r Z^v`, with four
distinct bytes and positive run lengths. The missing `X` prevents an
embedding. At excess one the only substitution must consume that `X`,
but the two exact blocks touch in the target. No byte between them is
available. Deleting `X` and inserting both outer runs costs `g+2`.
This example requires the deletion term in the recurrence.

[`long_score`](../../src/aligner/global.rs) tries this scan when
`m > 64`, `g ≥ m`, the greedy embedding failed and the call has no
reusable scratch. At cutoff `g+1`, only the first two frontiers are
needed. A cutoff of `g` is already settled by the embedding test.
Recovery keeps its own script-building logic.

### Measurements of very unequal lengths

The first extra frontier (`08300b38` → `0a532842`) settled six calls
on the original and structural panels. All six improved on both hosts,
with summed ratios 0.0742 on Xeon 6975P-C portable and 0.0797 on
EPYC 7763 SIMD. This small sample motivated a separate comparison
covering substitutions, a query deletion and unrelated inputs.

In that comparison (`c95208ca` → `3f7d6fd8`) the third frontier reduced
the number of calls allocating heap storage from 636 to 171 among 1,190
requests. The short length ranged from 65 to 8,192, and the long length
was two, four or sixteen times the short length. The summed ratios were
0.3102 on EPYC 7763 portable and 0.3194 on EPYC 9V74 SIMD. Medians were
0.9960 and 0.9657, and worst ratios were 1.641 and 1.768. The additional
frontier costs work even on a request eventually settled at excess one.
A failed scan leaves the matrix work essentially unchanged. See
[the full solver comparison](measurements.md) for the cost of these
failures.

## A feasible gap at an unknown position

For a gap of length `g` and a split after `r` short bytes, pair the
prefix at displacement zero and the suffix at displacement `g`. Let
`P(i)` count prefix mismatches through `i` bytes and `M(i)` minimize the
mismatches over all splits through `i`. Both start at zero.

```text
P(i+1) = P(i) + [Q[i] != T[i]]
M(i+1) = min(P(i+1), M(i) + [Q[i] != T[g+i]])
```

The split is either after the new byte or already in the previous
prefix. Since `P(i) ≥ M(i)`, the minimum cannot decrease. This justifies
abandoning the scan when the allowed number of mismatches is exceeded.
It rules out only these scripts. Several gaps might be cheaper.

A completed [`single_gap_bound`](../../src/aligner/global.rs) gives a
feasible price `g + M(m) ≤ n` in one pass with two counters. It can
reduce the Myers ceiling or meet a lower bound from a
[wavefront trial](narrow-wavefront.md). The more general
`sparse_bound` also pays for the entire script, including the ends
and all edits between literal anchors. A bad anchor can make the
estimate expensive. Neither a failed placement nor a predicted
price can exclude an optimal path.

The [wavefront scheduler](narrow-wavefront.md) tries the scan only after
a displaced pilot has missed. It uses twice the initial Myers slack as
a limit on `M(i)` and requires the current excess ceiling to exceed
both that value and 192. The time is linear in `m` with constant space.
The scan may improve the upper bound even when no second wavefront
is affordable. Its [paired measurements](narrow-wavefront.md#measurements-of-displaced-searches)
include separated-gap controls where a single split can overprice the
optimum.
