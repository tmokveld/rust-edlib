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
build_driver() {
    local tag=$1 dir=$2 driver_cfg=; shift 2
    if [[ $dir != "$root" ]]; then
        driver_cfg=--cfg=edlib_legacy
    elif [[ $mode == neon || $mode == neon-native ]]; then
        driver_cfg=--cfg=edlib_neon
    elif [[ $reference == current || $reference == avx2 ]]; then
        # Both sides must have a batch API before comparing callback streams.
        driver_cfg=--cfg=edlib_batch
    fi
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
require_columns() {
    local role=$1 n=$2 k=$3 log=$4 carry
    for carry in true false; do
        grep -Fxm1 "rust-edlib: executed $isa $role m=$n n=$n stop=$n k=$k local=$carry" "$log" || {
            echo "no observed $isa $role at ${n}x$n k=$k local=$carry" >&2
            exit 1
        }
    done
}
require_batch() {
    local log=$1 backend=$2 role n; shift 2
    for role in batch prefix suffix; do
        for n in "$@"; do
            grep -Fxm1 "rust-edlib: executed $backend $role lanes=$n" "$log" || {
                echo "no observed $backend $role execution ($n lanes)" >&2
                exit 1
            }
        done
    done
}
case $mode in
    default) build_driver candidate "$root" ;;
    avx2|avx512) build_driver candidate "$root" --features "$mode" ;;
    both)
        build_driver candidate "$root" --features avx2-audit,avx512-audit
        candidate/check --audit-bands 2>bands || { tail -20 bands >&2; exit 1; }
        for isa in avx2 avx512f; do
            words=8
            if [[ $isa == avx512f ]]; then words=16; fi
            if grep -q "^runtime $isa available: true " bands; then
                grep -Fxm1 "rust-edlib: executed $isa infix words=$words local=true" bands || {
                    echo "no observed $isa update at $words live words" >&2
                    exit 1
                }
            elif grep "^rust-edlib: executed $isa " bands; then
                echo "unexpected $isa execution without runtime support" >&2
                exit 1
            fi
        done ;;
    native-avx2|native)
        # Never enable AVX-512 in the AVX2 audit, even on a host with both.
        if [[ $mode == native-avx2 ]]; then
            isa=avx2
            build_driver candidate "$root" --features avx2-audit
            audit=--audit-avx2
        else
            isa=avx512f
            build_driver candidate "$root" --features avx512-audit
            audit=--audit
        fi
        # A path's distance prepass cannot stand in for the configured score,
        # nor can one of the checkpoint children stand in for the trace case.
        candidate/check "$audit" distance 2>dispatch || { tail -20 dispatch >&2; exit 1; }
        require_columns distance 8192 2048 dispatch
        candidate/check "$audit" path 2>path-dispatch || { tail -20 path-dispatch >&2; exit 1; }
        require_columns checkpoint 8192 2048 path-dispatch
        require_columns trace 1280 640 path-dispatch
        if [[ $mode == native-avx2 ]]; then
            grep -Fxm1 'rust-edlib: propagated avx2 carry' dispatch || {
                echo 'no observed AVX2 carry propagation' >&2
                exit 1
            }
            if grep '^rust-edlib: executed avx2 trace m=513 n=95 ' path-dispatch; then
                echo 'unexpected AVX2 trace below the 96-column threshold' >&2
                exit 1
            fi
            for n in 96 97; do
                grep -m1 "^rust-edlib: executed avx2 trace m=513 n=$n stop=$n " path-dispatch || {
                    echo "no AVX2 trace at $n columns" >&2
                    exit 1
                }
            done
        fi
        candidate/check "$audit" infix 2>infix-dispatch || { tail -20 infix-dispatch >&2; exit 1; }
        for carry in true false; do
            grep -Em1 "^rust-edlib: executed $isa infix words=[1-9][0-9]* local=$carry$" infix-dispatch || {
                echo "no observed $isa multiword infix update (local=$carry)" >&2
                exit 1
            }
        done
        # Pass the audited feature to the standalone test crate too: only
        # an AVX2 build can require the second compact YMM work bound.
        feature=avx512
        if [[ $mode == native-avx2 ]]; then feature=avx2; fi
        for test in infix_batch overhang; do
            rustc --edition=2024 -O --cfg edlib_counters --cfg "feature=\"$feature\"" --test "$root/tests/$test.rs" \
                --extern "rust_edlib=$tmp/candidate/release/librust_edlib.rlib" -o "candidate/$test"
            "candidate/$test" --nocapture --quiet 2>>batch-dispatch || { tail -20 batch-dispatch >&2; exit 1; }
        done
        if [[ $mode == native-avx2 ]]; then
            require_batch batch-dispatch avx2 4 8 16 32
        else
            require_batch batch-dispatch avx512f 8 16
            if grep -q '^runtime avx512bw available: true ' dispatch; then
                require_batch batch-dispatch avx512bw 32 64
            else
                if ! grep -q '^runtime avx512bw available: false ' dispatch ||
                   grep '^rust-edlib: executed avx512bw ' batch-dispatch; then
                    echo 'inconsistent AVX-512BW detection and execution' >&2
                    exit 1
                fi
                # Only short queries: an ordinary 17-32 byte batch must not
                # satisfy the fallback audit for a CPU without AVX-512BW.
                candidate/overhang --nocapture --quiet --exact narrow_high_lane_matches_at_both_discounted_edges \
                    2>narrow-dispatch || { tail -20 narrow-dispatch >&2; exit 1; }
                require_batch narrow-dispatch avx512f 16
            fi
        fi ;;
    neon) build_driver candidate "$root" --features neon ;;
    neon-native)
        case $(uname -m) in
            arm64|aarch64) ;;
            *) echo 'native NEON audit requires a native ARM64 host' >&2; exit 1 ;;
        esac
        build_driver candidate "$root" --features neon-audit
        candidate/check --audit-neon > /dev/null 2>dispatch || { tail -20 dispatch >&2; exit 1; }
        for role in distance trace checkpoint split infix; do
            grep -Em1 "^rust-edlib: executed neon $role words=[1-9][0-9]* stop=[0-9]+ k=[0-9]+$" dispatch || {
                echo "no dense NEON $role observed" >&2
                exit 1
            }
        done
        for role in distance checkpoint infix; do
            grep -Em1 "^rust-edlib: executed neon $role words=[1-9][0-9]* stop=[0-9]+ k=2048 sparse=true$" dispatch || {
                echo "no sparse NEON $role observed at k=2048" >&2
                exit 1
            }
        done
        for role in {batch,prefix,suffix}-u{8,16,32,64}; do
            grep -m1 "^rust-edlib: executed neon $role " dispatch || { echo "no NEON $role observed" >&2; exit 1; }
        done
        candidate/check --fallback-neon > /dev/null 2>fallback || { tail -20 fallback >&2; exit 1; }
        if grep '^rust-edlib: executed neon ' fallback; then
            echo 'unexpected NEON execution in portable controls' >&2
            exit 1
        fi ;;
    *) usage ;;
esac
if [[ $mode == native-avx2 || $mode == native || $mode == neon-native ]]; then
    if [[ $mode == neon-native ]]; then isa=neon; fi
    rustc --edition=2024 -O --test "$root/tests/incremental.rs" \
        --extern "rust_edlib=$tmp/candidate/release/librust_edlib.rlib" -o candidate/incremental
    candidate/incremental --nocapture --quiet 2>incremental-dispatch || {
        tail -20 incremental-dispatch >&2
        exit 1
    }
    # Require real multiword updates for each native group size, including
    # groups that process several independent vectors concurrently.
    case $isa in
        neon) widths=(2 4 8) ;;
        avx2) widths=(4 8 16) ;;
        avx512f) widths=(8 16) ;;
    esac
    for lanes in "${widths[@]}"; do
        grep -Em1 "^rust-edlib: executed $isa incremental lanes=$lanes words=([2-9]|[1-9][0-9]+)$" incremental-dispatch || {
            echo "no observed $isa multiword incremental update ($lanes lanes)" >&2
            exit 1
        }
    done
fi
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
