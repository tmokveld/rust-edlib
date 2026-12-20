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

[`search`](../../src/aligner/global/wave.rs) can stop after a pilot,
start a wider trial, or return bounds to
[`long_score`](../../src/aligner/global.rs). Progress estimates and
CPU feature tests only choose among these options. A wider trial starts
at layer zero. Myers can skip prices below the proved lower bound and
use a feasible price as a ceiling. It builds its own state. The
`GlobalProbe` entry points let an outer solver finish without repeating
this automatic wavefront probe.
