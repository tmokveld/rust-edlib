# Contributing to rust-edlib

Run the commands below from the repository root.

## Build, test and generate API docs

The default Rust build needs no C or C++ compiler. To check that it builds, passes the tests and generates documentation with both compilers disabled, run:

```sh
CC=false CXX=false cargo build --locked
CC=false CXX=false cargo test --locked
CC=false CXX=false cargo test --locked --release
CC=false CXX=false cargo doc --locked --no-deps
```

Open `target/doc/rust_edlib/index.html` to browse the API docs.

## SIMD tests and diagnostics

[GitHub Actions](.github/workflows/ci.yml) tests the portable build with both compilers disabled, individual features and the combined build on x86-64 and ARM64.

Run the combined build on either architecture. For the native checks, choose a command that matches your CPU. Each native check requires the named backend to execute.

```sh
cargo test --locked --features avx2,avx512,neon
bash tools/differential.sh current both         # x86 features, allow fallback
bash tools/differential.sh current native-avx2  # require observed AVX2 execution
bash tools/differential.sh current native       # require observed AVX-512F execution
bash tools/differential.sh current neon-native  # require observed NEON execution
```

See the [x86-64](tools/edlib-bench/README.md#native-simd-comparison) and [ARM64](tools/edlib-bench/README.md#native-arm64-controls) controls for native measurements and diagnostics. For comparisons by CPU and workload, see the [Native SIMD measurements workflow](https://github.com/tmokveld/rust-edlib/actions/workflows/simd.yml).

## Differential fuzzing

The separate `fuzz/` workspace needs nightly Rust and a C++ compiler for libFuzzer. It has two targets:

- `alignment` checks scores, spans, edit paths and CIGARs against scalar dynamic programming in all four modes.
- `search` checks prepared and batched endpoint streams, including overhangs and early stopping, and incremental global distances at every prefix and on cloned branches.

Install the tools and run a short campaign for each target:

```sh
rustup toolchain install nightly --profile minimal
cargo +nightly install cargo-fuzz --version 0.13.2 --locked
cargo +nightly fuzz run alignment -- -runs=5000
cargo +nightly fuzz run search -- -runs=5000
```

On x86-64, exercise each backend and automatic dispatch with the same oracles:

```sh
for features in avx2 avx512 avx2,avx512; do
  for target in alignment search; do
    RUSTFLAGS=-Ctarget-cpu=x86-64 cargo +nightly fuzz run --features="$features" "$target" -- -runs=5000
  done
done
```

For extended campaigns on native ARM64, enable NEON. Omit `--features neon` for portable runs.

```sh
cargo +nightly fuzz run --features neon alignment -- -runs=1000000 -timeout=10
cargo +nightly fuzz run --features neon search -- -runs=1000000 -timeout=10
```

The [fuzzing workflow](.github/workflows/fuzz.yml) runs both targets on pull requests, nightly and on demand. To replay a failure, pass the saved input after the target name, for example `cargo +nightly fuzz run search fuzz/artifacts/search/crash-…`.
