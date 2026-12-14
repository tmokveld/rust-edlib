# Benchmark results

The [benchmark](../tools/edlib-bench/README.md) compares the portable build of rust-edlib in this checkout with [C++ Edlib at `python-1.3.9`](https://github.com/Martinsos/edlib/tree/f8afceb49ab0095c852e0b8b488ae2c88e566afd).

Times are **median nanoseconds per pair** over 30 Criterion samples. Both libraries get the same fixed inputs. Ratios use unrounded times. An Edlib / rust-edlib ratio above 1× favors rust-edlib. To see how the results vary across 12 seeds and different edit distributions, run the [Rust-only controls](../tools/edlib-bench/README.md#rust-only-controls) with `--panel regressions`.

## Score only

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

## Score + all optimal ends

The query is a single `a` and the target is a million copies of `a`. Both libraries return all one million end locations. A score-only search could stop at the first byte.

| Search | Query bp | Target bp | Cutoff | Distance | rust-edlib ns/pair | Edlib ns/pair | Edlib / rust-edlib |
|---|---:|---:|---:|---:|---:|---:|---:|
| infix | 1 | 1000000 | none | 0 | 340519 | 4576562 | 13.44× |

## Score + path

These calls use `align` with `AlignmentTask::Path` and Edlib's `EDLIB_TASK_PATH` on four of the score-only pairs. Timings include constructing and freeing the results. The runner checks both scores and replays both paths before timing.

| Search | Query bp | Target bp | Cutoff | Distance | rust-edlib ns/pair | Edlib ns/pair | Edlib / rust-edlib |
|---|---:|---:|---:|---:|---:|---:|---:|
| global | 500 | 500 | none | 1 | 5846 | 15315 | 2.62× |
| global | 1005 | 1000 | none | 7 | 11787 | 31023 | 2.63× |
| global | 10005 | 10000 | none | 104 | 312543 | 722426 | 2.31× |
| infix | 65 | 2178 | 1 | 0 | 8650 | 13212 | 1.53× |
