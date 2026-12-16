#!/usr/bin/env bash
# No arguments: current portable vs current avx512 (runtime fallback allowed).
# native, native-avx2 and neon-native require observed execution of the selected ISA.
set -euo pipefail
usage() {
    echo 'usage: differential.sh [current [avx2|avx512|both|native-avx2|native|neon|neon-native] | V0.5.1_DIR [default|avx2|avx512|both|native-avx2|native] | avx2 avx512]' >&2
    echo '       differential.sh current native-avx2|native|neon-native --audit-only' >&2
    exit 2
}
root=$(cd "$(dirname "$0")/.." && pwd)
reference=${1:-current}
mode=${2:-avx512}
if (( $# > 2 )); then
    [[ $# == 3 && $reference == current && $3 == --audit-only &&
       ( $mode == native-avx2 || $mode == native || $mode == neon-native ) ]] || usage
fi
case $reference in
    current)
        [[ $mode != default ]] || usage
        baseline=$root
        label='current portable' ;;
    avx2)
        [[ $# == 2 && $mode == avx512 ]] || usage
        label='current avx2' ;;
    *)
        [[ $mode != neon* ]] || usage
        baseline=$(cd "$reference" && pwd)
        label=v0.5.1 ;;
esac
tmp=$(mktemp -d "${TMPDIR:-/tmp}/rust-edlib.XXXXXXXX")
tmp=$(cd "$tmp" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
cp "$root/rust-toolchain.toml" "$tmp/"
cd "$tmp"
if [[ $reference != current && $reference != avx2 ]]; then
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
driver_cfg=
if [[ $mode == neon || $mode == neon-native ]]; then driver_cfg=--cfg=edlib_neon; fi
build_driver() {
    local tag=$1 dir=$2; shift 2
    # The standalone rustc driver does not run Cargo's final ThinLTO step.
    # Give it native objects, not bitcode that GNU ld cannot consume.
    local cargo_env=(CARGO_PROFILE_RELEASE_LTO=off)
    # The x86 batch audit checks work up to an early callback break.
    if [[ $tag == candidate && ( $mode == native-avx2 || $mode == native ) ]]; then
        cargo_env+=(RUSTFLAGS=--cfg=edlib_counters)
    fi
    env "${cargo_env[@]}" cargo build --manifest-path "$dir/Cargo.toml" --offline --locked --release --lib --no-default-features --target-dir "$tmp/$tag" "$@"
    rustc --edition=2024 -O $driver_cfg "$root/tools/differential.rs" --extern "rust_edlib=$tmp/$tag/release/librust_edlib.rlib" -o "$tmp/$tag/check"
}
case $mode in
    default) build_driver candidate "$root" ;;
    avx2|avx512) build_driver candidate "$root" --features "$mode" ;;
    both) build_driver candidate "$root" --features avx2,avx512 ;;
    native-avx2|native)
        # Never enable AVX-512 in the AVX2 audit, even on a host with both.
        if [[ $mode == native-avx2 ]]; then
            isa=avx2
            lanes=(8 4)
            build_driver candidate "$root" --features avx2-audit
            audit=--audit-avx2
        else
            isa=avx512f
            lanes=(16 8)
            build_driver candidate "$root" --features avx512-audit
            audit=--audit
        fi
        # Only configured scores and unit paths count, never unrelated run
        # reconstruction or a fallback that happened to return correct scores.
        candidate/check "$audit" 2>dispatch || { tail -20 dispatch >&2; exit 1; }
        if [[ $mode == native-avx2 ]]; then
            grep -Fx 'rust-edlib: propagated avx2 carry' dispatch || {
                echo 'no observed AVX2 carry propagation' >&2
                exit 1
            }
        fi
        for role in distance trace checkpoint; do
            for local in true false; do
                grep -m1 "^rust-edlib: executed $isa $role .* local=$local$" dispatch || {
                    echo "no observed $isa $role execution (local=$local)" >&2
                    exit 1
                }
            done
        done
        # Check both lane widths against the scalar suffix oracle using the
        # same audited rlib. Historical differential baselines predate batches.
        rustc --edition=2024 -O --cfg edlib_counters --test "$root/tests/infix_batch.rs" \
            --extern "rust_edlib=$tmp/candidate/release/librust_edlib.rlib" -o candidate/batch
        candidate/batch --nocapture --quiet 2>batch-dispatch || { tail -20 batch-dispatch >&2; exit 1; }
        for n in "${lanes[@]}"; do
            grep -Fxm1 "rust-edlib: executed $isa batch lanes=$n" batch-dispatch || {
                echo "no observed $isa batch execution ($n lanes)" >&2
                exit 1
            }
        done ;;
    neon) build_driver candidate "$root" --features neon ;;
    neon-native)
        case $(uname -m) in
            arm64|aarch64) ;;
            *) echo 'native NEON audit requires a native ARM64 host' >&2; exit 1 ;;
        esac
        build_driver candidate "$root" --features neon-audit
        candidate/check --audit-neon > /dev/null 2>dispatch || { tail -20 dispatch >&2; exit 1; }
        for role in distance trace checkpoint split infix {batch,prefix,suffix}-u{8,16,32,64}; do
            grep -m1 "^rust-edlib: executed neon $role " dispatch || { echo "no NEON $role observed" >&2; exit 1; }
        done
        candidate/check --fallback-neon > /dev/null 2>fallback || { tail -20 fallback >&2; exit 1; }
        if grep '^rust-edlib: executed neon ' fallback; then
            echo 'unexpected NEON execution in portable controls' >&2
            exit 1
        fi ;;
    *) usage ;;
esac
if (( $# == 3 )); then
    grep '^runtime ' dispatch
    exit 0
fi
if [[ $reference == avx2 ]]; then
    build_driver baseline "$root" --features avx2
else
    build_driver baseline "$baseline"
fi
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
