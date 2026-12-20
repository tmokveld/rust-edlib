# Release notes

## Unreleased

### Global distance

- Literal global scores can use a narrow wavefront when most of the
  edit budget is already required by the length difference. A completed
  trial either settles the score or supplies bounds for another exact
  search. Callers finishing a search with `GlobalProbe` avoid repeating
  the automatic wavefront probe.
- Byte counts, a greedy embedding and a scan for one movable gap can
  settle or narrow more bounded searches. A single sliding Myers word
  now handles score limits through 63 on long inputs.
- For long literal inputs, the partition solver can restrict its search
  for matching evidence to the requested price and use adjacent pairs
  of seeds on small alphabets.

These changes preserve the inclusive edit limit, supported SIMD backends
and public interfaces. The new score shortcuts use literal equality.
Custom equalities and calls that need an edit path retain their own
search and recovery rules.

### Measured effects

On 448 global score requests the ratio of summed times to 0.12.0
was 0.388 for the portable build on an EPYC 9V45 and 0.398 for
runtime SIMD on an EPYC 9V74. A second trial can still be expensive.
In a separate panel of split insertions one SIMD request took 3.47
times as long. The [measurements](docs/proofs/measurements.md)
include the request counts, memory effects and backend usage.

### Relationship to Rattle and AnTT

The wavefront bounds, low-excess searches and sliding-word work draw
on algorithms studied and checked in Rattle using AnTT. The relationship
also runs in the other direction. Certified partitioning and corridors
were already part of rust-edlib. Work on their mathematical foundations
helped identify ways to limit the search for witnesses.

The Rust implementation has its own dispatch, arithmetic, memory
management and feature selection. The machine-checked proofs apply to
the corresponding research implementations. We check the Rust code
separately with differential tests, bounded-search cases and path replay.
The [alignment proofs](docs/proofs/README.md) explain the reasoning and
point to the production code and tests.
