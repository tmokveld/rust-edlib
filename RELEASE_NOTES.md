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

### Where the algorithms come from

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
