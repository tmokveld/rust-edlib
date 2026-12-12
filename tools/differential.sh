#!/usr/bin/env bash
# bash tools/differential.sh [current [avx512|native]]
# bash tools/differential.sh /path/to/pristine-v0.5.1 [default|avx512|native]
# No arguments: current portable vs current avx512 (runtime fallback allowed).
# native requires observed AVX-512F distance, checkpoint and traceback work.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
reference=${1:-current}
mode=${2:-avx512}
if (( $# > 2 )) || [[ $reference == current && $mode == default ]]; then
    echo 'usage: differential.sh [current [avx512|native] | V0.5.1_DIR [default|avx512|native]]' >&2
    exit 2
fi
if [[ $reference == current ]]; then
    baseline=$root
    label='current portable'
else
    baseline=$(cd "$reference" && pwd)
    label=v0.5.1
fi
tmp=$(mktemp -d "${TMPDIR:-/tmp}/rust-edlib.XXXXXXXX")
tmp=$(cd "$tmp" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
cp "$root/rust-toolchain.toml" "$tmp/"
cd "$tmp"
if [[ $reference != current ]]; then
    # Never discover Cargo configuration or a build script in the supplied tree.
    # Materialize regular files only and authenticate what will actually build.
    mkdir -p snapshot/src/{aligner,path}
    files=(Cargo.lock Cargo.toml src/{aligner.rs,aligner/global.rs,aligner/infix.rs,kernel.rs,lib.rs,myers.rs,path.rs,path/cuts.rs,word.rs})
    for file in "${files[@]}"; do
        install -m 600 "$baseline/$file" "snapshot/$file"
    done
    digest=(sha256sum)
    if ! command -v sha256sum >/dev/null; then digest=(shasum -a 256); fi
    actual=$(cd snapshot && "${digest[@]}" "${files[@]}" | "${digest[@]}")
    [[ ${actual%% *} == 55ea875ddbab7e05ce80404a04a663f0cf4cf748377ab2972c6031a705f2a24c ]] || { echo 'not pristine v0.5.1 library sources' >&2; exit 1; }
    baseline=$tmp/snapshot
fi
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET
build_driver() {
    local tag=$1 dir=$2; shift 2
    cargo build --manifest-path "$dir/Cargo.toml" --offline --locked --release --lib --no-default-features --target-dir "$tmp/$tag" "$@"
    rustc --edition=2024 -O "$root/tools/differential.rs" --extern "rust_edlib=$tmp/$tag/release/librust_edlib.rlib" -o "$tmp/$tag/check"
}
case $mode in
    default) build_driver candidate "$root" ;;
    avx512) build_driver candidate "$root" --features avx512 ;;
    native)
        build_driver candidate "$root" --features avx512-audit
        # Isolate the configured score + unit path. Neither a successful build
        # nor dispatch during unrelated run reconstruction counts as evidence.
        candidate/check --audit 2>dispatch || { tail -20 dispatch >&2; exit 1; }
        for role in distance trace checkpoint; do
            grep -m1 "^rust-edlib: executed avx512f $role " dispatch || { echo "no SIMD $role observed" >&2; exit 1; }
        done ;;
    *) echo 'expected default, avx512 or native' >&2; exit 2 ;;
esac
build_driver baseline "$baseline"
for tag in baseline candidate; do
    "$tag/check" --paths "$tag/paths" >"$tag/results" 2>"$tag/log" || { tail -20 "$tag/log" >&2; exit 1; }
done
grep '^runtime ' candidate/log
diff -u baseline/results candidate/results
# Extended CIGAR losslessly encodes the unit operations. Legacy pins are
# enforced in each process; other replayed optimal choices are informational.
paste baseline/paths candidate/paths | awk -F '\t' '
    NF != 4 || $1 != $3 { print "unpaired unit path at record", NR; exit 1 }
    $2 != $4 { differences++ }
    $1 == "Global 2048 2049 Some(1)" { seen++; print "A^2048 vs A^2049, k=1:", $2, "vs", $4 }
    END {
        if (seen != 1) { print "expected one A^2048 tie control"; exit 1 }
        print "Alternative optimal unit paths:", differences+0, "of", NR
    }'
echo "$label vs current $mode differential passed"
