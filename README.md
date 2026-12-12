# rust-edlib

rust-edlib is a Rust library for exact pairwise alignment of byte slices. It computes the Levenshtein distance and supports global, prefix, suffix and infix alignment. All four modes support an inclusive cutoff.

rust-edlib uses Myers' bit-parallel algorithm to update up to 64 query positions at a time. The banding and traceback algorithms are adapted from [Martin Šošić's Edlib](https://github.com/Martinsos/edlib).

## Add to your project

Install [rust-edlib](https://crates.io/crates/rust-edlib) from crates.io:

```sh
cargo add rust-edlib
```

rust-edlib requires Rust 1.89.0 or newer. The default build uses only safe Rust and has no dependencies.

With `--features avx512`, rust-edlib detects AVX-512F at runtime on x86-64 and can use it for multiword global scoring and traceback. Other CPUs use the portable implementation.

## Comparing a read with a reference

Pass the read first (the query) and the reference second (the target). Each insertion, deletion or substitution costs one edit.

The read `CAG` matches the first three bases of `CAGCAA`. A global alignment counts the remaining `CAA` as three edits. A prefix alignment leaves those bases out, so the distance is zero.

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

The best prefix, suffix or substring can be empty, all four functions return `Result<usize, AlignError>`.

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

## Benchmark results

The [benchmark](tools/edlib-bench/README.md) compares the portable build of rust-edlib in this checkout with [C++ Edlib at `python-1.3.9`](https://github.com/Martinsos/edlib/tree/f8afceb49ab0095c852e0b8b488ae2c88e566afd).

Times are **median nanoseconds per pair** over 30 Criterion samples. Both libraries get the same fixed inputs. Ratios use unrounded times. An Edlib / rust-edlib ratio above 1× favors rust-edlib. To see how the results vary across 12 seeds and different edit distributions, run the [Rust-only controls](tools/edlib-bench/README.md#rust-only-controls) with `--panel regressions`.

### Score only

rust-edlib uses the distance functions. Edlib's `EDLIB_TASK_DISTANCE` also returns optimal end locations. For suffix searches, the runner reverses both inputs before timing Edlib's prefix search.

The first four global pairs use a 1% chance of a substitution, insertion or deletion at each target base. The second 100,000 bp case uses 20%. The two million-base pairs use 0.01% and 0.1%, respectively. The 500 bp pair differs by just one substitution. `distance` trims the matching prefix and suffix, leaving a single byte to score on each side. That shortcut explains the unusually large ratio in the first row.

| Search | Query bp | Target bp | Cutoff | Distance | rust-edlib ns/pair | Edlib ns/pair | Edlib / rust-edlib |
|---|---:|---:|---:|---:|---:|---:|---:|
| global | 500 | 500 | none | 1 | 23 | 4252 | 183.95× |
| global | 1005 | 1000 | none | 7 | 5011 | 8517 | 1.70× |
| global | 10005 | 10000 | none | 104 | 64002 | 129860 | 2.03× |
| global | 100023 | 100000 | none | 964 | 1381274 | 3704048 | 2.68× |
| global | 100030 | 100000 | none | 18186 | 37795750 | 122848020 | 3.25× |
| global | 999993 | 1000000 | none | 104 | 6137958 | 17787230 | 2.90× |
| global | 999965 | 1000000 | none | 1030 | 13770438 | 92772646 | 6.74× |
| global | 64 | 64 | 8 | 8 | 163 | 577 | 3.53× |
| global | 64 | 64 | 7 | no match | 162 | 525 | 3.24× |
| global | 512 | 512 | 24 | 24 | 1034 | 3987 | 3.86× |
| global | 512 | 512 | 23 | no match | 1032 | 3855 | 3.74× |
| global | 999965 | 1000000 | 1030 | 1030 | 13069083 | 28008729 | 2.14× |
| global | 999965 | 1000000 | 1029 | no match | 13062916 | 27757583 | 2.12× |
| prefix | 65 | 81 | none | 8 | 277 | 841 | 3.03× |
| suffix | 65 | 81 | none | 8 | 209 | 804 | 3.85× |
| prefix | 512 | 640 | 24 | 24 | 2889 | 4272 | 1.48× |
| suffix | 512 | 640 | 24 | 24 | 2809 | 4314 | 1.54× |
| infix | 512 | 1536 | 24 | 24 | 8070 | 10689 | 1.32× |
| infix | 65 | 2178 | 1 | 0 | 847 | 10202 | 12.04× |

For bounded global searches, the runner sets the cutoff to the exact distance and then one edit below it. The short pairs differ by 8 or 24 substitutions. The million-base case reuses the 0.1% mixed-edit pair.

The prefix and suffix cases add 16 bases at the free end for the 65 bp read and 128 for the 512 bp read. The 512 bp infix case adds 512 bases on each side. In the 65 bp infix case, the first copy differs by one base and the exact match is at the end.

### Score + all optimal ends

The query is a single `a` and the target is a million copies of `a`. Both libraries return all one million end locations. A score-only search could stop at the first byte.

| Search | Query bp | Target bp | Cutoff | Distance | rust-edlib ns/pair | Edlib ns/pair | Edlib / rust-edlib |
|---|---:|---:|---:|---:|---:|---:|---:|
| infix | 1 | 1000000 | none | 0 | 340519 | 4576562 | 13.44× |

### Score + path

These calls use `align` with `AlignmentTask::Path` and Edlib's `EDLIB_TASK_PATH` on four of the score-only pairs. Timings include constructing and freeing the results. The runner checks both scores and replays both paths before timing.

| Search | Query bp | Target bp | Cutoff | Distance | rust-edlib ns/pair | Edlib ns/pair | Edlib / rust-edlib |
|---|---:|---:|---:|---:|---:|---:|---:|
| global | 500 | 500 | none | 1 | 5846 | 15315 | 2.62× |
| global | 1005 | 1000 | none | 7 | 11787 | 31023 | 2.63× |
| global | 10005 | 10000 | none | 104 | 312543 | 722426 | 2.31× |
| infix | 65 | 2178 | 1 | 0 | 8650 | 13212 | 1.53× |

## License

[MIT](LICENSE).