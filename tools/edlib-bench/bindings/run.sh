#!/usr/bin/env bash
# Run the same target, forks and score reads against three release builds.
set -euo pipefail
if [[ $# != 1 ]]; then
    echo 'usage: bash run.sh NEW_OUTPUT_DIRECTORY' >&2
    exit 2
fi
bench=$(cd "$(dirname "$0")" && pwd)
mkdir "$1"
out=$(cd "$1" && pwd)
cd "$bench/../../.."
if [[ -z ${RUSTUP_TOOLCHAIN:-} ]] && command -v rustup >/dev/null; then
    # The bindings pin a newer compiler than the root library.
    RUSTUP_TOOLCHAIN=$(cd rust-edlib-py && rustup show active-toolchain | awk '{print $1}')
    export RUSTUP_TOOLCHAIN
fi
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET
export LC_ALL=C RAYON_NUM_THREADS=1
cc=${CC:-cc}
case $(uname -s) in
    Darwin) timing=-l; library=librust_edlib.1.dylib ;;
    Linux) timing=-v; library=librust_edlib.so.1 ;;
    *) echo 'Requires macOS or Linux' >&2; exit 2 ;;
esac
digest=(sha256sum)
if ! command -v sha256sum >/dev/null; then digest=(shasum -a 256); fi

# Build and install into the new directory, never into the caller's Python.
# Keep the compiler and release settings identical across all Rust crates.
echo "Building in $out (see build.log)" >&2
{
    set -x
    uname -a
    if [[ $(uname -s) == Darwin ]]; then sysctl machdep.cpu.brand_string; else lscpu; fi
    rustc -vV; cargo -V; "$cc" --version; cmake --version; maturin --version; python3 -V
    cargo build --locked --lib --release --features avx2,avx512,neon --target-dir "$out/core"
    rustc --edition=2024 -O -C lto=thin -C codegen-units=1 "$bench/workload.rs" \
        --extern "rust_edlib=$out/core/release/librust_edlib.rlib" -o "$out/rust"
    cmake -S rust-edlib-c -B "$out/build" -DCMAKE_BUILD_TYPE=Release
    cmake --build "$out/build" --config Release
    cmake --install "$out/build" --config Release --prefix "$out/sdk"
    "$cc" -O3 -std=c99 -Wall -Wextra -Werror "$bench/workload.c" -I"$out/sdk/include" \
        -L"$out/sdk/lib" -lrust_edlib -Wl,-rpath,"$out/sdk/lib" -o "$out/c"
    python3 -m venv "$out/venv"
    py=$out/venv/bin/python
    maturin build --manifest-path rust-edlib-py/Cargo.toml --locked --release --interpreter "$py" \
        --target-dir "$out/extension" --out "$out/wheel"
    "$py" -I -m pip install --no-index --no-deps "$out"/wheel/*.whl
    cd "$out"
    extension=$("$py" -I -c 'import rust_edlib._native as m; print(m.__file__)')
    "$py" -I "$bench/workload.py" generate > reference.scores
    "${digest[@]}" "$bench"/workload.{rs,c,py} "$bench/run.sh" fixture.bin reference.scores \
        rust c "sdk/lib/$library" "$py" "$extension" wheel/*.whl > SHA256SUMS
    set +x
} > "$out/build.log" 2>&1

# Check every distance at every read against independent pairwise calls before
# timing. Timed clients consume the same snapshots but only report their sums.
select_client() {
    client=$1
    if [[ $client == python ]]; then
        cmd=("$py" -I "$bench/workload.py")
    else
        cmd=("./$client")
    fi
}
clients=(rust c python)
for name in "${clients[@]}"; do
    select_client "$name"
    "${cmd[@]}" check > "$client.scores"
    cmp reference.scores "$client.scores"
done
rounds=7
for ((i=0; i<rounds; ++i)); do
    for ((j=0; j<3; ++j)); do
        select_client "${clients[(i+j)%3]}"
        echo "$i $client" >> order.log
        /usr/bin/time "$timing" "${cmd[@]}" time > "$client.$i.tsv" 2> "$client.$i.log"
        cut -f1-3 "$client.$i.tsv" > "$client.totals"
        cmp reference.totals "$client.totals"
    done
done
"$py" -I "$bench/workload.py" summary "$rounds" | tee summary.tsv
