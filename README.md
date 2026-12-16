# rust-edlib

rust-edlib is a Rust library for exact pairwise alignment and [approximate substring search](#finding-a-read-in-a-longer-reference) on byte slices. Its [Rust API](#rust-api) supports global, prefix, suffix and infix alignment with an inclusive edit limit.

rust-edlib uses Myers' bit-parallel algorithm to update up to 64 query positions at a time. The banding and traceback algorithms are adapted from [Martin Šošić's Edlib](https://github.com/Martinsos/edlib).

The [benchmark results](docs/benchmarks.md) compare rust-edlib with C++ Edlib for scoring, finding all optimal ends and recovering an edit path.

## Add to your project

Install [rust-edlib](https://crates.io/crates/rust-edlib) from crates.io:

```sh
cargo add rust-edlib
```

rust-edlib requires Rust 1.89.0 or newer. The default build uses only safe Rust and has no dependencies.

With `--features avx512`, rust-edlib detects AVX-512F at runtime on x86-64 and can use it for multiword global scoring and traceback. Other CPUs use the portable implementation.

## Rust API

Pass the query first and the target second, both as byte slices (`&[u8]`). Each insertion, deletion or substitution costs one edit. Choose the function by the result you need:

| Task | Call | Result |
| --- | --- | --- |
| [Count edits](#comparing-a-read-with-a-reference) | `distance(query, target)` | Minimum edits across both full inputs |
| [Locate a substring](#finding-a-read-in-a-longer-reference) | `infix_locate(query, target)` | Score and one optimal target range, without traceback |
| [Get one edit path](#reading-the-edit-path) | `align_runs(query, target, mode, cutoff, pairs)` | Score, target range and coalesced edit runs, or `None` above the cutoff |
| [Find all optimal ends](#finding-all-optimal-ends) | `align(query, target, &config)` | Best score and all reported optimal ends, optionally with starts and one path |
| [Visit every end within a cutoff](#finding-a-read-in-a-longer-reference) | `InfixQuery::new(query)` | A reusable query whose `endpoints_at_most` method streams overlapping hits |
| [Search several short queries](#searching-for-several-short-reads) | `ShortInfixBatch::new(queries)` | A reusable batch for equal-length queries of 1 to 64 bytes |

Use `prefix_`, `suffix_` or `infix_` with `distance` or `locate` to choose which target ends are free. To [set an inclusive edit limit](#setting-an-edit-limit), append `_at_most` to the function name and pass `k` last. `Ok(None)` means the best score exceeds `k`.

For infix search, `align` reports only ends tied for the best score. Both prepared types also let you stream **every** end with a score at most `k`, even after an exact match. Use [`ShortOverhang`](#allowing-reads-to-overhang-a-target) to discount query bytes that extend past a target edge.

## Comparing a read with a reference

The read (query) `CAG` matches the first three bases of the reference (target) `CAGCAA`. A global alignment counts the remaining `CAA` as three edits. A prefix alignment leaves those bases out, so the distance is zero.

```rust
use rust_edlib::{AlignError, distance, infix_distance, prefix_distance, suffix_distance};

fn main() -> Result<(), AlignError> {
    let target = b"CAGCAA";
    assert_eq!(distance(b"CAG", target)?, 3);
    assert_eq!(prefix_distance(b"CAG", target)?, 0);
    assert_eq!(suffix_distance(b"CAA", target)?, 0);
    assert_eq!(suffix_distance(b"CAG", target)?, 1); // Closest suffix: CAA.
    assert_eq!(infix_distance(b"AGC", target)?, 0);
    Ok(())
}
```

Every mode consumes the whole query. The mode determines which part of the target counts toward the distance.

| Mode | Target span | Score only |
|---|---|---|
| `Global` (NW) | The entire target | `distance` |
| `Prefix` (SHW) | A prefix starting at byte zero | `prefix_distance` |
| `Suffix` (reverse SHW) | A suffix ending at `target.len()` | `suffix_distance` |
| `Infix` (HW) | Any contiguous substring | `infix_distance` |

The best prefix, suffix or substring can be empty. All four functions return `Result<usize, AlignError>`.

## Setting an edit limit

The distance from `ACGT` to `AGGGA` is three. With a cutoff of three, `distance_at_most` returns `Ok(Some(3))`. Lower the cutoff to two and it returns `Ok(None)`. The same rule applies to prefix, suffix and infix searches.

```rust
use rust_edlib::{
    AlignError, distance_at_most, infix_distance_at_most, prefix_distance_at_most,
    suffix_distance_at_most,
};

fn main() -> Result<(), AlignError> {
    assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 3)?, Some(3));
    assert_eq!(distance_at_most(b"ACGT", b"AGGGA", 2)?, None);

    // ATG is one edit from ACG; each mode ignores a different target flank.
    assert_eq!(prefix_distance_at_most(b"ACG", b"ATGTT", 1)?, Some(1));
    assert_eq!(prefix_distance_at_most(b"ACG", b"ATGTT", 0)?, None);

    assert_eq!(suffix_distance_at_most(b"ACG", b"TTATG", 1)?, Some(1));
    assert_eq!(suffix_distance_at_most(b"ACG", b"TTATG", 0)?, None);

    assert_eq!(infix_distance_at_most(b"ACG", b"TTATGTT", 1)?, Some(1));
    assert_eq!(infix_distance_at_most(b"ACG", b"TTATGTT", 0)?, None);
    Ok(())
}
```

If you have an estimate instead of a hard limit, use `distance_with_hint(query, target, hint)`. It returns the exact global distance even when the hint is too low. `Err(AlignError::InputTooLong)` means the dimensions or band arithmetic exceed platform limits, or a required buffer reservation failed.

## Finding a read in a longer reference

The read `ACG` is one edit from `ATG` in `TTATGTT`. To find those three bases, use `infix_locate_at_most`. The range `2..5` lets you slice the original reference directly.

```rust
fn main() -> Result<(), rust_edlib::AlignError> {
    let reference = b"TTATGTT";
    let hit = rust_edlib::infix_locate_at_most(b"ACG", reference, 1)?.unwrap();

    assert_eq!(hit.score, 1);
    assert_eq!(hit.target, 2..5);
    assert_eq!(&reference[hit.target], b"ATG");
    Ok(())
}
```

`prefix_locate`, `suffix_locate` and `infix_locate` each return one optimal half-open byte range and its score. They compare bytes literally and skip traceback. If several suffixes tie, `suffix_locate` chooses the longest. The `*_locate_at_most` variants return `Ok(None)` when the best score exceeds the cutoff.

To score the same read against many references, prepare it once with `let prepared = InfixQuery::new(query)?;`. Each call to `prepared.distance(target)?` or `prepared.distance_at_most(target, k)?` reuses the query's equality masks and has its own scratch space. For a single reference or an exact substring search (`k = 0`), call `infix_distance` or `infix_distance_at_most` directly.

To visit every match within a cutoff, use `prepared.endpoints_at_most(target, k, visit)?` on a mutable prepared query. It reuses scratch space and calls `visit(end, score)` in increasing order of exclusive end, including overlaps and nonoptimal scores up to `k`. Return `ControlFlow::Continue(())` to keep searching or `ControlFlow::Break(())` to stop.

### Searching for several short reads

When all reads have the same length (1 to 64 bytes), `ShortInfixBatch` prepares them together. It owns the equality masks, so you can drop the input reads and share the batch across threads. `batch.query_len()` returns the length of each read in bytes. Use `ShortInfixBatch::with_equalities` for extra symmetric byte matches.

```rust
use rust_edlib::{AlignError, ShortInfixBatch};
use std::ops::ControlFlow;

fn main() -> Result<(), AlignError> {
    let reads = ShortInfixBatch::new(&[b"AC", b"CA"]).unwrap();
    let mut ends = [Vec::new(), Vec::new()];
    let flow = reads.endpoints_at_most(b"ACAC", 0, |index, end, score| {
        ends[index].push((end, score));
        ControlFlow::Continue(())
    })?;
    assert!(flow.is_continue());
    assert_eq!(ends[0], [(2, 0), (4, 0)]);
    assert_eq!(ends[1], [(3, 0)]);
    Ok(())
}
```

The index is the read's position in the input, even for duplicate reads. Ends increase within each read, but different reads can interleave. To search just one read without preparing it again, call `reads.query_endpoints_at_most(index, target, k, visit)?` with a two-argument `visit(end, score)` callback.

### Allowing reads to overhang a target

Use `ShortOverhang` to discount read bytes that extend past either end of a target. Prepare it once for the batch's read length. The penalty for `r` overhanging bytes is `floor(r as f32 * cost)`, rounded separately at each end. The cost must be from zero to one. `Some(max)` caps the overhang at each end; `None` allows up to the read length minus one. `Some(0)` disables overhangs.

For example, `ACGT` can match `CG` with one byte outside each end. At cost `0.5` both penalties round down to zero:

```rust
use rust_edlib::{AlignError, ShortInfixBatch, ShortOverhang};
use std::ops::ControlFlow;

fn main() -> Result<(), AlignError> {
    let batch = ShortInfixBatch::new(&[b"ACGT"]).unwrap();
    let edge = ShortOverhang::new(batch.query_len(), 0.5, Some(1)).unwrap();
    let mut hits = Vec::new();
    let flow = batch.overhang_suffix_at_most(b"CG", 0, &edge, |index, end, score| {
        hits.push((index, end, score));
        ControlFlow::Continue(())
    })?;
    assert!(flow.is_continue());
    assert_eq!(hits, [(0, 3, 0)]); // Virtual end: 2 target bytes + 1 overhang.
    Ok(())
}
```

Pass the **whole target** to each method. `overhang_prefix_at_most` visits real ends from one through `min(target.len(), read_length + k)` and allows a left overhang. Use ordinary `endpoints_at_most` for later real ends, ignoring any ends already covered by the prefix. `overhang_suffix_at_most` visits only virtual ends `target.len() + r` for a positive right overhang `r`. It also allows a left overhang if the read spans both edges. Both methods skip empty targets and honor the same cutoff, ordering and early stopping rules as the batch search.

## Finding all optimal ends

The read `AC` occurs twice in `TACGAC`. `infix_distance` stops at the first exact match. Use `align` to get both ranges and an edit path for the first one.

```rust
use rust_edlib::{AlignConfig, AlignError, AlignmentMode, AlignmentTask, CigarFormat, align};

fn main() -> Result<(), AlignError> {
    let config = AlignConfig {
        mode: AlignmentMode::Infix,
        task: AlignmentTask::Path,
        max_distance: Some(0),
        ..Default::default()
    };
    let result = align(b"AC", b"TACGAC", &config)?;

    assert_eq!(result.edit_distance(), Some(0));
    assert!(result.locations().unwrap().eq([1..3, 4..6]));
    println!("{}", result.cigar(CigarFormat::Extended).unwrap()); // 2=
    Ok(())
}
```

Choose `AlignmentTask` according to what you need from `align`:

| Task | Result on a match |
|---|---|
| `Distance` | Distance and all reported optimal ends |
| `Locations` | Also the corresponding starts |
| `Path` | Also one optimal edit path for the first reported span |

`locations()` returns half-open ranges in increasing end order. For each infix end, it uses the earliest optimal start. `start_locations()` returns the starts alone. Even with `Distance`, `end_offsets()` gives the exclusive ends, here `3` and `6`. For Edlib compatibility, `end_locations()` gives inclusive ends, here `2` and `5`. An inclusive end of `-1` means offset zero.

`AlignConfig::default()` selects `Global` and `Distance` with no cutoff and no extra equalities. Set `additional_equalities` to treat pairs of bytes as equal in either order. With `max_distance: Some(k)`, `align` accepts distances up to and including `k`. If the best score exceeds `k`, the call still succeeds, but `edit_distance()` returns `None`, the ends are empty and there are no starts or path.

## Reading the edit path

The extended CIGAR `2=` describes two matching bases at `1..3`. `path()` returns one operation per alignment step for that first span. If you only want one optimal range and a path, `align_runs` groups consecutive operations of the same kind. Three matching bases become a single run of length three:

```rust
use rust_edlib::{AlignError, AlignmentMode, CigarFormat, EditOperation, Run, align_runs};

fn main() -> Result<(), AlignError> {
    let hit = align_runs(b"TAG", b"xxTAG", AlignmentMode::Suffix, Some(0), &[])?.unwrap();
    assert_eq!(hit.target, 2..5);
    assert_eq!(hit.runs, [Run { op: EditOperation::Match, len: 3 }]);
    assert_eq!(hit.cigar(CigarFormat::Extended).to_string(), "3=");
    Ok(())
}
```

With the read as the query, `Insert` (`I`) consumes one read byte and `Delete` (`D`) consumes one reference byte. `Match` (`=`) and `Mismatch` (`X`) each consume one byte from both sequences. Standard CIGAR combines adjacent matches and mismatches into `M` runs.

## Tests and documentation

Run these commands from the repository root to build the library, run the tests and generate the API docs with the C and C++ compilers disabled:

```sh
CC=false CXX=false cargo build --locked
CC=false CXX=false cargo test --locked
CC=false CXX=false cargo test --locked --release
CC=false CXX=false cargo doc --locked --no-deps
```

Open `target/doc/rust_edlib/index.html` to browse the API docs. [GitHub Actions](.github/workflows/ci.yml) runs the portable debug and release tests with both compilers disabled and tests the `avx512` feature separately.

### Differential fuzzing

The separate `fuzz/` workspace needs nightly Rust and a C++ compiler for libFuzzer. Run either target from the repository root:

```sh
rustup toolchain install nightly --profile minimal
cargo +nightly install cargo-fuzz --version 0.13.2 --locked
cargo +nightly fuzz run alignment -- -runs=5000
cargo +nightly fuzz run search -- -runs=5000
```

`alignment` checks scores, spans, edit paths and CIGARs against scalar dynamic programming in all four modes. `search` checks prepared and batched endpoint streams, including overhangs and early stopping. The [fuzzing workflow](.github/workflows/fuzz.yml) runs both targets on pull requests, nightly and on demand. To replay a failure, pass the saved input after the target name, for example `cargo +nightly fuzz run search fuzz/artifacts/search/crash-…`.

## Related projects

[Bitfront](https://github.com/tmokveld/bitfront) can switch between wavefront search and rust-edlib’s bit-parallel algorithm during an alignment. Use Bitfront if you need affine gap penalties, local alignment or a command-line tool for searching FASTA and FASTQ files. It also provides Python and C bindings.

## License

[MIT](LICENSE).