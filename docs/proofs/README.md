# Why global scoring is exact

A fast search can fail in two ways. It may prove that no path costs at most
the requested limit. It may also run out of time or space allocated to a
speculative algorithm. The second outcome leaves the original problem open.
This distinction matters whenever a cheap test runs before an exact solver.

These notes give mathematical arguments for the shortcuts in
[rust-edlib](../../README.md) and describe the assumptions made when
implementing them. They are hand-written proofs. They do not establish
machine-checked correctness of the Rust code.

| Question | Argument | Code |
| --- | --- | --- |
| When is the diagonal, a subsequence or a script with one gap enough? | [Literal certificates](literal-certificates.md) | [Global dispatch](../../src/aligner/global.rs) |
| Why can a long displacement fit in a small frontier? | [Narrow wavefront](narrow-wavefront.md) | [Trials and extensions](../../src/aligner/global/wave.rs) |
| How can one 64-bit word cover a long input at limit 63? | [Sliding Myers](sliding-word.md) | [Single-word passes](../../src/word.rs) |
| Why can a proposed partition or a restricted search certify the full answer? | [Partitions and corridors](partitions.md) | [Certified searches](../../src/certified.rs) |

## One specification

Write `Q[:i]` and `T[:j]` for prefixes of lengths `i` and `j`.
Let `D(i,j)` be the least cost of a script transforming the first into the
second. Positions are boundaries between bytes. An edge increases one or
both coordinates by one. Classifying the last edge gives

```text
D(i,0) = i                     D(0,j) = j
D(i,j) = min(D(i-1,j)   + 1,                     delete a query byte
             D(i,j-1)   + 1,                     insert a target byte
             D(i-1,j-1) + [Q[i-1] != T[j-1]])    match or substitute
```

Brackets denote 0 or 1. Empty inputs follow from the boundaries. For
literal global scores we may exchange the strings and exchange insertions
with deletions. Use `m = |Q| ≤ n = |T|` and `g = n − m` after that exchange.
Every script needs at least `g` edits. Pairing the first `m` bytes and
inserting the rest costs at most `n`. A limit `k` is inclusive. An exact
script of cost `k` is a hit, and `k ≥ n` is unrestricted even when the
caller passes `usize::MAX`.

### Two useful inequalities

Moving one endpoint by a byte changes the optimum by at most one. One
direction follows by appending a gap. For the reverse, remove the last
occurrence of that byte in the alignment, dropping its gap or leaving its
partner unpaired. This costs at most one extra edit.

Consequently every candidate for `D(i+1,j+1)` costs at least `D(i,j)`.
When the two new bytes agree, the diagonal attains this lower bound.
This proves both **monotonicity on a fixed diagonal** and cancellation of
a common suffix. Reversing a script also proves cancellation of a common
prefix. [Core::new](../../src/aligner/global.rs) trims the prefix before
testing the suffix, so the trimmed ranges never overlap. A path returned
for the core can be framed with those literal matches.

## What the caller can rely on

- A feasible script gives an **upper** bound. It may tighten a search.
  Only an accompanying lower bound of the same value proves optimality.
- A complete failure through price `p` proves a **lower** bound `p+1`.
  It proves a caller-visible miss only when that bound exceeds the caller's
  limit. Predictions may fail at smaller prices and must then be retried.
- Scores do not specify a particular optimal CIGAR. The extra score-only
  tests preserve the existing path algorithms and their choices on ties.
  `GlobalProbe::diagonal_score()` returns `None` when the proof is
  inconclusive. `GlobalProbe::distance_at_most(k)` returns `Ok(None)`
  only on a proved miss.
- Literal tests use the full byte alphabet, including 0 and 255. Custom
  equality pairs go through the equality-aware algorithms. In particular,
  disjoint byte sets need not be disjoint under a custom equality.
  Prefix, suffix and infix modes have different endpoint conditions.
  A global displacement bound cannot simply be applied to a free end.
- [Dimension checks](../../src/aligner.rs) guard expressions involving
  both lengths, a band and padding. A required unrepresentable search
  returns `AlignError::InputTooLong`. A speculative allocation failure
  can discard an attempted shortcut without deciding the score.

## Checking the implementation

Run these commands from the repository root. The feature flags compile
the corresponding backends. Actual execution depends on the host and the
size and shape of each problem.

```sh
cargo test --locked
cargo test --locked --release --features avx2,avx512,neon
RUSTFLAGS="-C overflow-checks=yes" cargo test --locked --release --lib
```

The [global unit tests](../../src/aligner/global/tests.rs) check the
shortcuts directly. [Public score tests](../../tests/global_score.rs),
[run replay](../../tests/run_alignment.rs) and
[alignment tests](../../tests/alignment.rs) exercise their contracts.
A useful way to review a change is to force both paths of each admission
test, compare against the recurrence above, and check limits immediately
below, at and above the optimum.
