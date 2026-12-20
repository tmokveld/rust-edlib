# A single Myers word through price 63

[Global specification](README.md) · [Word scanner](../../src/word.rs) · [Horizontal update](../../src/kernel.rs)

A word of 64 **differences** represents 65 row values once its top
value is known. This distinction lets a long literal global score move
its query window even at an inclusive cutoff of 63.

Myers's [bit-vector algorithm](https://doi.org/10.1145/316542.316550)
updates many dynamic programming cells using differences represented
as bits. [Edlib](https://doi.org/10.1093/bioinformatics/btw753) applies
banded bit-vector search to global and other alignment modes. The issue
here is how to retain the relevant rows while *moving* one word. A
fixed stride of eight leaves too little overlap as the required
displacement approaches 64. The global endpoints tell us when a
smaller stride is sufficient.

## One column

Normalize a cell by subtracting its northwest value. Let `v` be the
old vertical difference and `h` the incoming horizontal difference,
both in `{−1,0,+1}`. Let `c` be zero for equality and one otherwise.
The two known neighbors, west and north, have values `v` and `h`.
The new value and outgoing differences are

```text
x = min(v+1, h+1, c)
outgoing horizontal = x−v
outgoing vertical   = x−h
```

They remain in `{−1,0,+1}`. For example, `x ≤ v+1` and `x ≥ v−1`
because `v ≤ 1` and all candidates are nonnegative. Encode a column
of `v` by disjoint bit masks `Pv` and `Mv` for +1 and −1, low row
number in the low bit. Zero has neither bit set. Popcounts of a prefix
recover its change from the top.

The outgoing horizontal sign is

- negative if `v = +1` and either the bytes match or `h = −1`,
- positive if `v = −1`, or if `v = 0`, the bytes differ and `h ≠ −1`,
- zero otherwise.

In `sum = (Eq & Pv) + Pv` the carry out of a bit is exactly
`Pv & (Eq | carry_in)`. This is the negative case above. The first
carry is zero because the top horizontal step is a paid insertion.
Induction down the word makes the carry into each other bit the
incoming negative horizontal sign. When `Pv` is clear, the sum bit
equals the carry in. When `Pv` is set and `Eq` clear, it is the
complement of that carry. Hence the implementation can compute

```text
Ph = Mv | !(sum | Eq | Pv)
Mh = Pv & (Eq | !sum)
```

The mirrored sign rules, exchanging `v` and `h`, give the next
vertical masks using `Ph,Mh` shifted one row and the paid top step.
The old vertical and new horizontal masks suffice. No absolute value
is packed into a lane. The word addition wraps deliberately to discard
its final carry. In a paired multiword kernel a wider addition instead
carries into the next block before discarding the final carry.

## A moving window

Use displacement `z = j−i` and `g = n−m ≥ 0`. The prefix needs at
least `|z|` edits and the suffix at least `|g−z|`. Thus for every
path through limit `k`, every visited vertex satisfies

```text
−b ≤ z ≤ g+b                b = floor((s−g)/2)
```

where the implementation takes `s = max(56,k)` and `g ≤ k ≤ 63`.
Using `s ≥ k` can only admit extra cells. In a column `j` this gives
rows `j−g−b` through `j+b`, clipped to the real grid.

Suppose a tile starts at query boundary `B`. Its last row is `B+64`.
Advance through column `J = B+64−b`. No earlier column needs a row
past that bottom. At `J` the earliest potentially useful row is

```text
J−g−b = B+64−g−2b ≥ B+64−s.
```

Move the tile by `u = 64−s` rows, shortened if necessary to put the
final tile exactly at the query end. Thus the new top lies at or
above every useful row at the cut. In the next column even the first
useful row is strictly below the new top. A paid horizontal edge at
the top therefore suffices. At the cut, initialize the newly exposed
bottom rows by paid deletions from the old bottom. A path within the
limit could not have needed those rows earlier.

Inductively each stored value is the price of a real path subject to
the window boundaries, and every path through the requested limit
is represented or dominated by a cheaper one. The restricted value
can overestimate a distant score. Only a final value at most `k` can
be returned as the optimum. This also explains why the final tile
continues all the way to the target end.

### Early rejection

At a cut column `J` the row `r = J−g` leaves equal lengths to the
sink. A path crossing at any row `i` must still pay at least `|i−r|`.
The stored column has unit-bounded vertical differences, so

```text
column(r) ≤ column(i) + |i−r|.
```

Any complete path costing at most `k` would force `column(r) ≤ k`.
The strict test `column(r) > k` is therefore conclusive.

## Word boundaries and recovery

A slide discards the low `u` signs, shifts the overlap down, and
fills the newly introduced signs with +1. The top value comes from
the old column **before** shifting. A circular literal profile clears
each departing byte bit and sets the entering one in the same slot.
Rotation by `B mod 64` restores row order. The step is between one
and eight, so neither a zero stride nor a shift by 64 occurs. Reading
a prefix of zero rows uses a checked shift and the empty mask.

For example, at `g = k = 63` we have `b = 0`. At column 64 the
earliest viable row is 1. A slide by eight could lose it. A slide
by one preserves it and still makes progress.

[`scan`](../../src/word.rs) uses a fixed 256-word literal profile
(2,048 bytes), plus constant column state. It reads each target column
once and changes each query position in the circular profile at most
twice, once on entry and once on exit. Thus time is linear in the
combined lengths. Near price 63 more columns require a slide, a change
of the top score and an early rejection check.

[`long_score`](../../src/aligner/global.rs) uses the scanner when the
trimmed shorter input exceeds 64 bytes and the remaining ceiling is
at most 63. Inputs of 64 bytes or fewer already fit in a fixed word.
At price 64 the formula for a slide can give a stride of zero. Higher
ceilings retain the other complete solvers, including multiword SIMD
when available. Score-only calls permit the smaller
strides through 63. Hints and narrow path recovery keep their existing
56-price limit and eight-row stride except at the last slide.
[Tests](../../src/aligner/global/tests.rs) compare the one- through
seven-row cases with scalar dynamic programming and exercise the
extreme diagonals.

## Measurements at the word boundary

The change from `614b60d8` to `0091edd2` extends the score scanner
through price 63. The [paired calls](measurements.md) used 542
requests through price 192, varying alphabet, distance, displacement
and bound. Dense misses and late clusters extend the short length to
65,537. The following 97 requests had an inclusive cutoff from 57
through 63. Ratios include dispatch and the cost of fallbacks.

| Host and build | Faster / slower | Median | Sum | P95 | Worst |
| --- | ---: | ---: | ---: | ---: | ---: |
| EPYC 7763 portable | 97 / 0 | 0.3654 | 0.5316 | 0.9808 | 0.991 |
| EPYC 9V74 SIMD | 83 / 14 | 0.5056 | 0.7160 | 1.101 | 1.158 |

The number of these calls allocating heap storage fell from 81 to zero
on both builds. The largest additional live allocation fell from 68,640
bytes to zero. The worst SIMD ratio was a miss on two different
4,097-byte inputs. Across all 542 requests the
summed ratios were 0.9068 and 0.9609. On the original 448 requests
they were 1.006 and 1.009. Reducing work at the word boundary does
not imply an improvement on an unrelated mix of cutoffs.
