# Literal score certificates

[Global specification](README.md) · [Code](../../src/aligner/global.rs) · [Regression tests](../../src/aligner/global/tests.rs)

In this note bytes compare by value and the endpoints are fixed.
Let `m ≤ n` be the lengths of the trimmed inputs `Q,T` and `g = n−m`.
Bounds refer to the cost of a **complete** alignment.

## Count the bytes an edit can supply

For any fixed set of byte values `B`, let `C(S)` count the bytes of
`S` in `B`, including repetitions. One edit increases `C` by at most
one. Thus `C(T)−C(Q)` is a lower bound. This works even if a competitor
aligns entirely different pairs.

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

For nonzero markers, count trailing zero bits and round down to a
multiple of eight. The result `8j` is between 0 and 56. Right-shifting
each original word by this amount and keeping its low byte recovers
the differing pair at index `i+j` in a word starting at `i`. Clearing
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

This relaxation is used by the score scan. A `GlobalProbe` or a direct
trace asks for the complete original classification, including the
first pair and the number of mismatch runs. The distinction also matters
on dimension errors. [`score_diagonal`](../../src/aligner/global.rs)
retains the original equal-length, first-budget-at-least-32 exception
only for the complete classification. A prefix miss, a certified tail
or a relaxed first pair cannot newly bypass `InputTooLong`.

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

At the sink this is the original score minus `g`. Zero excess is
equivalent to embedding the entire short string in the long string.
Choosing each earliest matching position leaves at least as much room
for the rest as any other choice. This proves the greedy test in
`subsequence_blocks`, including failure when too few bytes remain.
Empty cores have already been settled by length.

After a failed embedding, `small_excess` can decide excess one or two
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
